//! What can be asked about the past (reference: `history/historyQueries.ts`).
use super::{buckets, Bucket, HistoryState, HistoryStatus, Index, Resolved, Run, Span, Timeline, Values};
use crate::attribution::Attribution;
use crate::db::Db;
use crate::expr::{Context, Expr};
use crate::ids::has_prefix;
use crate::query::{asks_witness, canonical, check_expressions, fail, parsed, Filter, Sums, Totals};
use crate::summary::{self, evaluation_doc};
use crate::time::point;
use anyhow::Result;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Whether the index knows the whole time that was asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum HistoryCoverage {
    Full,
    Partial,
    Building,
}
fn coverage(s: &HistoryStatus, from: Option<i64>, to: Option<i64>) -> HistoryCoverage {
    let is_ready = s.state == HistoryState::Ready;
    if !is_ready && s.covered_until.is_none() {
        return HistoryCoverage::Building;
    }
    let early = s.covered_from.is_some_and(|f| from.is_none_or(|a| a < f));
    let late = s.covered_until.zip(to).is_some_and(|(u, b)| b > u);
    if early || late || !is_ready {
        HistoryCoverage::Partial
    } else {
        HistoryCoverage::Full
    }
}

/// From the first time on, before the second.
pub type Range = (i64, i64);
fn range(v: &Value) -> Result<Range> {
    match v.as_array().map(Vec::as_slice) {
        Some([a, b]) => Ok((point(a, "range start")?, point(b, "range end")?)),
        _ => fail("A range needs two times: [from, to]."),
    }
}
fn as_range<'de, D: Deserializer<'de>>(d: D) -> Result<Range, D::Error> {
    range(&Value::deserialize(d)?).map_err(serde::de::Error::custom)
}
fn as_some_range<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Range>, D::Error> {
    let v = Value::deserialize(d)?;
    (!v.is_null()).then(|| range(&v)).transpose().map_err(serde::de::Error::custom)
}
fn check(range: Range, what: &str) -> Result<Range> {
    if range.0 < range.1 {
        Ok(range)
    } else {
        fail(format!("{what} needs a range with start < end."))
    }
}
/// One or several.
fn prefixes<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Prefix {
        One(String),
        Many(Vec<String>),
    }
    Ok(match Option::<Prefix>::deserialize(d)? {
        None => vec![],
        Some(Prefix::One(p)) => vec![p],
        Some(Prefix::Many(p)) => p,
    })
}

/// When a value has to have been there.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Period {
    #[default]
    All,
    /// Right before.
    At(i64),
    /// At some time in between, the second one excluded.
    FromTo(i64, i64),
    /// The same with the second one.
    Between(i64, i64),
    /// From beginning to end.
    Within(i64, i64),
}
impl Period {
    fn from_json(v: &Value) -> Result<Self> {
        let pair = |k: &str| v.get(k).map(range).transpose();
        if let Some(at) = v.get("asOf") {
            Ok(Self::At(point(at, "asOf")?))
        } else if let Some((a, b)) = pair("fromTo")? {
            Ok(Self::FromTo(a, b))
        } else if let Some((a, b)) = pair("between")? {
            Ok(Self::Between(a, b))
        } else if let Some((a, b)) = pair("containedIn")? {
            Ok(Self::Within(a, b))
        } else if v["all"] == true {
            Ok(Self::All)
        } else {
            fail("Unknown time selection: use asOf, fromTo, between, containedIn or all.")
        }
    }
    fn check(self) -> Result<(Option<i64>, Option<i64>)> {
        let (a, b) = match self {
            Self::All => return Ok((None, None)),
            Self::At(t) => return Ok((Some(t), Some(t))),
            Self::FromTo(a, b) => check((a, b), "fromTo")?,
            Self::Between(a, b) => check((a, b), "between")?,
            Self::Within(a, b) => check((a, b), "containedIn")?,
        };
        Ok((Some(a), Some(b)))
    }
    fn has(self, from: i64, to: Option<i64>) -> bool {
        match self {
            Self::All => true,
            Self::At(t) => from < t && to.is_none_or(|to| to >= t),
            Self::FromTo(a, b) => from < b && to.is_none_or(|to| to > a),
            Self::Between(a, b) => from <= b && to.is_none_or(|to| to > a),
            Self::Within(a, b) => from >= a && to.is_some_and(|to| to <= b),
        }
    }
}
impl<'de> Deserialize<'de> for Period {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::from_json(&Value::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}

/// The fields as an expression sees them.
pub(super) struct Matcher<'i> {
    filter: Expr,
    fields: &'i [String],
}
impl<'i> Matcher<'i> {
    pub fn new(filter: &Expr, c: &'i Resolved) -> Result<Self> {
        check_expressions(std::iter::once(filter), false)?;
        if asks_witness(filter) {
            return fail("The history index does not know which changes a server has received.");
        }
        filter.needs().fields.iter().try_for_each(|f| c.position(f).map(|_| ()))?;
        Ok(Self { filter: filter.clone(), fields: &c.fields })
    }
    fn of(filter: Option<&Filter>, c: &'i Resolved) -> Result<Option<Self>> {
        filter.map(|f| Self::new(&f.parsed("History filter")?, c)).transpose()
    }
    pub fn test(&self, values: &Values, doc_id: &str, at: i64) -> bool {
        let fields = self.fields.iter().zip(values).filter_map(|(f, v)| Some((f.clone(), v.clone()?)));
        let doc = Value::Object(evaluation_doc(fields.collect(), Some(at)));
        let c = Context { origin: "history", doc_id: Some(doc_id), last_modified_at: Some(at), ..Context::of(&doc) };
        self.filter.test(&c)
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HistoryQuery {
    pub time: Period,
    /// None: all of the index.
    #[serde(default)]
    pub fields: Option<Vec<String>>,
    /// About the document when the value was set.
    #[serde(default)]
    pub filter: Option<Filter>,
    #[serde(default, rename = "idPrefix", deserialize_with = "prefixes")]
    pub id_prefixes: Vec<String>,
    #[serde(default)]
    pub doc_id: Option<String>,
    /// Only values set by an agent, or only others.
    #[serde(default)]
    pub agent: Option<bool>,
    /// The latest first.
    #[serde(default, rename = "direction", deserialize_with = "descending")]
    pub descending: bool,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub offset: usize,
}
fn descending<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    crate::query::descending(Option::<String>::deserialize(d)?.as_deref()).map_err(serde::de::Error::custom)
}
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryRow {
    pub doc_id: String,
    pub field: String,
    pub value: Value,
    pub valid_from: i64,
    pub valid_to: Option<i64>,
    /// Public signing key.
    pub author: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<Attribution>,
}
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct HistoryResult {
    pub rows: Vec<HistoryRow>,
    /// On all pages.
    pub total: usize,
    pub coverage: HistoryCoverage,
}

/// How many documents there were at the end of each bucket.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TrendQuery {
    #[serde(deserialize_with = "as_range")]
    pub range: Range,
    pub bucket: Bucket,
    /// Where days begin.
    #[serde(default)]
    pub utc_offset_minutes: i64,
    #[serde(default)]
    pub filter: Option<Filter>,
    #[serde(default, rename = "idPrefix", deserialize_with = "prefixes")]
    pub id_prefixes: Vec<String>,
    #[serde(default)]
    pub group_by: Option<String>,
    #[serde(default)]
    pub totals: Totals,
}
impl TrendQuery {
    pub fn of(range: Range, bucket: Bucket) -> Self {
        Self { range, bucket, utc_offset_minutes: 0, filter: None, id_prefixes: vec![], group_by: None, totals: Totals::new() }
    }
}
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct TrendPoint {
    pub start: i64,
    pub end: i64,
    pub label: String,
    pub key: Value,
    pub count: usize,
    pub totals: BTreeMap<String, Value>,
}
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Trend {
    /// None for buckets and groups without documents.
    pub points: Vec<TrendPoint>,
    pub coverage: HistoryCoverage,
}

/// For how long a field had each of its values.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DurationsQuery {
    pub field: String,
    #[serde(deserialize_with = "as_range")]
    pub range: Range,
    #[serde(default)]
    pub filter: Option<Filter>,
    #[serde(default, rename = "idPrefix", deserialize_with = "prefixes")]
    pub id_prefixes: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Duration {
    pub value: Value,
    pub count: usize,
    pub total_ms: i64,
    pub avg_ms: f64,
    pub min_ms: i64,
    pub max_ms: i64,
    pub docs: usize,
    pub median_ms: i64,
    pub p90_ms: i64,
}
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Durations {
    pub values: Vec<Duration>,
    pub coverage: HistoryCoverage,
}

/// From which value to which others a field went.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Transition {
    /// None: the field had no value.
    pub from: Option<Value>,
    pub to: Value,
    pub count: usize,
    /// How long the value before had been there.
    pub avg_after_ms: Option<f64>,
}
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Transitions {
    pub transitions: Vec<Transition>,
    pub coverage: HistoryCoverage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub enum ChangesBy {
    #[serde(rename = "_author")]
    Author,
    #[serde(rename = "docId")]
    DocId,
    #[serde(rename = "field")]
    Field,
    /// `agent` or `user`.
    #[serde(rename = "_agent")]
    Agent,
    #[serde(rename = "_app")]
    App,
    #[serde(rename = "_tool")]
    Tool,
    #[serde(rename = "_runId")]
    RunId,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChangeStatsQuery {
    #[serde(deserialize_with = "as_range")]
    pub range: Range,
    pub group_by: ChangesBy,
    /// None: all of the index.
    #[serde(default)]
    pub fields: Option<Vec<String>>,
    #[serde(default)]
    pub filter: Option<Filter>,
    #[serde(default, rename = "idPrefix", deserialize_with = "prefixes")]
    pub id_prefixes: Vec<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}
impl ChangeStatsQuery {
    pub fn of(range: Range, group_by: ChangesBy) -> Self {
        Self { range, group_by, fields: None, filter: None, id_prefixes: vec![], limit: None }
    }
}
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct ChangeStat {
    pub key: String,
    /// The field had another value right before.
    pub changes: usize,
    /// All, also the first value of a field.
    pub sets: usize,
}
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ChangeStats {
    pub stats: Vec<ChangeStat>,
    pub coverage: HistoryCoverage,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct AgentRunsQuery {
    #[serde(deserialize_with = "as_some_range")]
    pub range: Option<Range>,
    pub doc_id: Option<String>,
    #[serde(rename = "idPrefix", deserialize_with = "prefixes")]
    pub id_prefixes: Vec<String>,
    pub via: Option<String>,
    pub app: Option<String>,
    /// At most 1000, and 100 if none is given.
    pub limit: Option<usize>,
    /// The `next_cursor` of the page before.
    pub after: Option<String>,
}
/// What an agent did on one request.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentRun {
    /// The id of the run. `~` and the id of the entry for a change without one.
    pub run: String,
    pub run_id: Option<String>,
    pub from: i64,
    pub to: i64,
    pub author: String,
    pub via: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub tools: Vec<String>,
    pub entries: usize,
    /// The user agreed to every change.
    pub confirmed: bool,
    pub docs: Vec<RunDoc>,
}
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunDoc {
    pub doc_id: String,
    pub from: i64,
    pub to: i64,
    /// All that were changed, not only those of the index.
    pub fields: Vec<String>,
    pub tools: Vec<String>,
    pub entries: usize,
}
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentRuns {
    /// The last one first.
    pub runs: Vec<AgentRun>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    pub coverage: HistoryCoverage,
}

macro_rules! from_json {
    ($($t:ty)*) => { $(impl $t {
        /// As other programs write it. Times are milliseconds or ISO dates.
        pub fn from_json(v: &Value) -> Result<Self> {
            parsed(v)
        }
    })* };
}
from_json!(HistoryQuery TrendQuery DurationsQuery ChangeStatsQuery AgentRunsQuery);

/// The smallest one that so much of all are not above.
fn percentile(sorted: &[i64], percent: usize) -> i64 {
    sorted[((sorted.len() * percent).div_ceil(100)).clamp(1, sorted.len()) - 1]
}

impl Index {
    fn docs<'i>(&'i self, prefixes: &'i [String], only: Option<&'i String>) -> impl Iterator<Item = (&'i String, &'i Timeline)> {
        let one = only.map(|id| self.docs.get_key_value(id));
        let all = only.is_none().then(|| self.docs.iter());
        let wanted = |id: &str| prefixes.is_empty() || prefixes.iter().any(|p| has_prefix(id, p));
        one.flatten().into_iter().chain(all.into_iter().flatten()).filter(move |(id, _)| wanted(id))
    }
    fn agent(&self, id: Option<u32>) -> Option<&Attribution> {
        id.map(|a| self.agents.get(a))
    }
    /// The values that `wanted` says yes to, with their documents.
    fn spans<'i>(
        &'i self,
        fields: &[usize],
        prefixes: &'i [String],
        filter: Option<&Matcher>,
        wanted: impl Fn(&Span) -> bool,
    ) -> Vec<(&'i String, usize, Span<'i>)> {
        let mut out = vec![];
        for (id, d) in self.docs(prefixes, None) {
            for &f in fields {
                let spans = d.spans(f).into_iter().filter(|s| wanted(s));
                let spans = spans.filter(|s| filter.is_none_or(|m| m.test(&s.version.values, id, s.from)));
                out.extend(spans.map(|s| (id, f, s)));
            }
        }
        out
    }
    fn positions(&self, fields: Option<&Vec<String>>) -> Result<Vec<usize>> {
        match fields {
            None => Ok((0..self.config.fields.len()).collect()),
            Some(all) => all.iter().map(|f| self.config.position(f)).collect(),
        }
    }
    fn combine(&self, run: String, mut parts: Vec<(&String, &Run)>) -> AgentRun {
        parts.sort_by_key(|(id, r)| (r.from, *id));
        let mut tools: Vec<String> = vec![];
        for t in parts.iter().flat_map(|(_, r)| &r.tools) {
            if !tools.contains(t) {
                tools.push(t.clone());
            }
        }
        let (_, first) = parts[0];
        AgentRun {
            run,
            run_id: first.run_id.clone(),
            from: first.from,
            to: parts.iter().map(|(_, r)| r.to).max().unwrap_or(first.to),
            author: self.authors.get(first.author).clone(),
            via: first.via.clone(),
            app: first.app.clone(),
            model: first.model.clone(),
            tools,
            entries: parts.iter().map(|(_, r)| r.entries).sum(),
            confirmed: parts.iter().all(|(_, r)| r.confirmed),
            docs: parts
                .iter()
                .map(|(id, r)| RunDoc {
                    doc_id: id.to_string(),
                    from: r.from,
                    to: r.to,
                    fields: r.fields.iter().cloned().collect(),
                    tools: r.tools.clone(),
                    entries: r.entries,
                })
                .collect(),
        }
    }
}

/// These need a history index, see `set_history_setup`.
impl Db<'_> {
    /// The values of single fields, with who set them and how long they were there.
    pub fn query_history(&self, q: &HistoryQuery) -> Result<HistoryResult> {
        let (from, to) = q.time.check()?;
        let h = self.history_index()?;
        let (index, status) = h.ready()?;
        let fields = index.positions(q.fields.as_ref())?;
        let filter = Matcher::of(q.filter.as_ref(), &index.config)?;
        let prefixes = summary::prefixes(&q.id_prefixes);
        let mut found: Vec<(i64, &String, &String, Span)> = vec![];
        for (id, d) in index.docs(&prefixes, q.doc_id.as_ref()) {
            for &f in &fields {
                let spans = d.spans(f).into_iter().filter(|s| q.time.has(s.from, s.to) && q.agent.is_none_or(|a| a == s.agent.is_some()));
                let spans = spans.filter(|s| filter.as_ref().is_none_or(|m| m.test(&s.version.values, id, s.from)));
                let order = |at: i64| if q.descending { -at } else { at };
                found.extend(spans.map(|s| (order(s.from), id, &index.config.fields[f], s)));
            }
        }
        found.sort_by_key(|(at, id, field, _)| (*at, *id, *field));
        let row = |(_, id, field, s): &(i64, &String, &String, Span)| HistoryRow {
            doc_id: id.to_string(),
            field: field.to_string(),
            value: s.value.clone(),
            valid_from: s.from,
            valid_to: s.to,
            author: index.authors.get(s.author).clone(),
            agent: index.agent(s.agent).cloned(),
        };
        let rows = found.iter().skip(q.offset).take(q.limit.unwrap_or(usize::MAX)).map(row).collect();
        Ok(HistoryResult { rows, total: found.len(), coverage: coverage(&status, from, to) })
    }

    pub fn trend(&self, q: &TrendQuery) -> Result<Trend> {
        let (a, b) = check(q.range, "trend")?;
        let buckets = buckets(a, b, q.bucket, q.utc_offset_minutes)?;
        let h = self.history_index()?;
        let (index, status) = h.ready()?;
        let group = q.group_by.as_ref().map(|f| index.config.position(f)).transpose()?;
        let summed: Vec<usize> = q.totals.values().map(|t| index.config.position(&t.field)).collect::<Result<_>>()?;
        let filter = Matcher::of(q.filter.as_ref(), &index.config)?;
        let prefixes = summary::prefixes(&q.id_prefixes);

        // Versions that are there at the end of the same buckets together, then over all
        // of these: there are far fewer.
        let mut together: HashMap<(usize, usize, String), (Value, Sums)> = HashMap::new();
        for (id, d) in index.docs(&prefixes, None) {
            for v in &d.versions {
                let first = buckets.partition_point(|(_, end, _)| *end <= v.from);
                let end = v.to.map_or(buckets.len(), |to| buckets.partition_point(|(_, end, _)| *end <= to));
                if first >= end || !filter.as_ref().is_none_or(|m| m.test(&v.values, id, v.from)) {
                    continue;
                }
                let value = |f: usize| v.values[f].clone().unwrap_or(Value::Null);
                let key = group.map_or(Value::Null, value);
                let values: Vec<Value> = summed.iter().map(|f| value(*f)).collect();
                let sums = together.entry((first, end, canonical(&key))).or_insert_with(|| (key, Sums::default()));
                sums.1.add(&q.totals, &values);
            }
        }
        type Groups<'g> = BTreeMap<&'g String, (&'g Value, Sums)>;
        let mut each: Vec<Groups> = vec![BTreeMap::new(); buckets.len()];
        for ((first, end, id), (key, sums)) in &together {
            for groups in &mut each[*first..*end] {
                groups.entry(id).or_insert_with(|| (key, Sums::default())).1.merge(sums);
            }
        }
        let of_bucket = |(groups, (start, end, label)): (Groups, &(i64, i64, String))| {
            let point = |(key, sums): (&Value, Sums)| TrendPoint {
                start: *start,
                end: *end,
                label: label.clone(),
                key: key.clone(),
                count: sums.count,
                totals: sums.totals(&q.totals),
            };
            groups.into_values().map(point).collect::<Vec<_>>()
        };
        let points = each.into_iter().zip(&buckets).flat_map(of_bucket).collect();
        Ok(Trend { points, coverage: coverage(&status, Some(a), Some(b)) })
    }

    pub fn durations(&self, q: &DurationsQuery) -> Result<Durations> {
        let (a, b) = check(q.range, "durations")?;
        let h = self.history_index()?;
        let (index, status) = h.ready()?;
        let field = index.config.position(&q.field)?;
        let filter = Matcher::of(q.filter.as_ref(), &index.config)?;
        let prefixes = summary::prefixes(&q.id_prefixes);
        let ms = |s: &Span| s.to.map_or(b, |to| to.min(b)) - s.from.max(a);
        let mut groups: BTreeMap<String, (&Value, Vec<i64>, BTreeSet<&String>)> = BTreeMap::new();
        for (id, _, s) in index.spans(&[field], &prefixes, filter.as_ref(), |s| ms(s) > 0) {
            let g = groups.entry(canonical(s.value)).or_insert_with(|| (s.value, vec![], BTreeSet::new()));
            g.1.push(ms(&s));
            g.2.insert(id);
        }
        let one = |(value, mut all, docs): (&Value, Vec<i64>, BTreeSet<&String>)| {
            all.sort_unstable();
            let total: i64 = all.iter().sum();
            Duration {
                value: value.clone(),
                count: all.len(),
                total_ms: total,
                avg_ms: total as f64 / all.len() as f64,
                min_ms: all[0],
                max_ms: all[all.len() - 1],
                docs: docs.len(),
                median_ms: percentile(&all, 50),
                p90_ms: percentile(&all, 90),
            }
        };
        Ok(Durations { values: groups.into_values().map(one).collect(), coverage: coverage(&status, Some(a), Some(b)) })
    }

    pub fn transitions(&self, q: &DurationsQuery) -> Result<Transitions> {
        let (a, b) = check(q.range, "transitions")?;
        let h = self.history_index()?;
        let (index, status) = h.ready()?;
        let field = index.config.position(&q.field)?;
        let filter = Matcher::of(q.filter.as_ref(), &index.config)?;
        let prefixes = summary::prefixes(&q.id_prefixes);
        // None comes first.
        let mut groups: BTreeMap<(Option<String>, String), (Transition, i64)> = BTreeMap::new();
        for (_, _, s) in index.spans(&[field], &prefixes, filter.as_ref(), |s| (a..b).contains(&s.from)) {
            let before = s.previous.map(|(_, v)| v);
            let new = || (Transition { from: before.cloned(), to: s.value.clone(), count: 0, avg_after_ms: None }, 0);
            let (t, after) = groups.entry((before.map(canonical), canonical(s.value))).or_insert_with(new);
            t.count += 1;
            *after += s.previous.map_or(0, |(since, _)| s.from - since);
        }
        let one = |(t, after): (Transition, i64)| Transition { avg_after_ms: t.from.as_ref().map(|_| after as f64 / t.count as f64), ..t };
        Ok(Transitions { transitions: groups.into_values().map(one).collect(), coverage: coverage(&status, Some(a), Some(b)) })
    }

    /// The most changed first.
    pub fn change_stats(&self, q: &ChangeStatsQuery) -> Result<ChangeStats> {
        let (a, b) = check(q.range, "changeStats")?;
        let h = self.history_index()?;
        let (index, status) = h.ready()?;
        let fields = index.positions(q.fields.as_ref())?;
        let filter = Matcher::of(q.filter.as_ref(), &index.config)?;
        let prefixes = summary::prefixes(&q.id_prefixes);
        let mut groups: HashMap<&str, ChangeStat> = HashMap::new();
        for (id, field, s) in index.spans(&fields, &prefixes, filter.as_ref(), |s| (a..b).contains(&s.from)) {
            let agent = index.agent(s.agent);
            let label = |get: fn(&Attribution) -> &Option<String>| agent.and_then(|a| get(a).as_deref()).unwrap_or("");
            let key = match q.group_by {
                ChangesBy::Author => index.authors.get(s.author),
                ChangesBy::DocId => id,
                ChangesBy::Field => &index.config.fields[field],
                ChangesBy::Agent => agent.map_or("user", |_| "agent"),
                ChangesBy::App => label(|a| &a.app),
                ChangesBy::Tool => label(|a| &a.tool),
                ChangesBy::RunId => label(|a| &a.run_id),
            };
            let g = groups.entry(key).or_insert_with(|| ChangeStat { key: key.into(), ..Default::default() });
            g.sets += 1;
            g.changes += usize::from(s.previous.is_some());
        }
        let mut stats: Vec<ChangeStat> = groups.into_values().collect();
        stats.sort_by(|x, y| (y.changes, y.sets, &x.key).cmp(&(x.changes, x.sets, &y.key)));
        stats.truncate(q.limit.unwrap_or(usize::MAX));
        Ok(ChangeStats { stats, coverage: coverage(&status, Some(a), Some(b)) })
    }

    /// What agents did, one entry for each run.
    pub fn agent_runs(&self, q: &AgentRunsQuery) -> Result<AgentRuns> {
        let range = q.range.map(|r| check(r, "agentRuns")).transpose()?;
        let after: Option<(i64, String)> = match &q.after {
            Some(c) => serde_json::from_str(c).or_else(|_| fail("Invalid agentRuns cursor."))?,
            None => None,
        };
        let h = self.history_index()?;
        let (index, status) = h.ready()?;
        let prefixes = summary::prefixes(&q.id_prefixes);
        let wanted = |r: &Run| {
            range.is_none_or(|(a, b)| r.from < b && r.to >= a)
                && q.via.as_ref().is_none_or(|v| *v == r.via)
                && q.app.as_ref().is_none_or(|a| r.app.as_ref() == Some(a))
        };
        let mut by_run: HashMap<&String, Vec<(&String, &Run)>> = HashMap::new();
        for (id, d) in index.docs(&prefixes, q.doc_id.as_ref()) {
            for r in d.runs.iter().filter(|r| wanted(r)) {
                by_run.entry(&r.run).or_default().push((id, r));
            }
        }
        let end = |parts: &[(&String, &Run)]| parts.iter().map(|(_, r)| r.to).max().unwrap_or(0);
        let mut order: Vec<(i64, &String)> = by_run.iter().map(|(run, parts)| (end(parts), *run)).collect();
        order.retain(|at| after.as_ref().is_none_or(|(to, run)| *at < (*to, run)));
        order.sort_unstable_by(|a, b| b.cmp(a));
        let limit = q.limit.unwrap_or(100).clamp(1, 1000);
        let more = order.len() > limit;
        order.truncate(limit);
        let next_cursor = order.last().filter(|_| more).map(|(to, run)| json!([to, run]).to_string());
        let runs = order.iter().map(|(_, run)| index.combine(run.to_string(), by_run.remove(run).unwrap_or_default())).collect();
        Ok(AgentRuns { runs, next_cursor, coverage: coverage(&status, range.map(|r| r.0), range.map(|r| r.1)) })
    }
}
