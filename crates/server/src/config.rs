//! `config.json` of a server: who may administer what, limits, and settings of parts
//! that this server does not have yet, which are checked and kept
//! (reference: `serverConfig.ts`, `CapabilityMatcher.ts`, `node/server/config.ts`).
use crate::limits::Settings;
use anyhow::{bail, ensure, Context, Result};
use mindoodb_core::now_ms;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Principal {
    pub username: String,
    #[serde(rename = "publicsignkey")]
    pub key: String,
}
impl Principal {
    /// Anybody. Only allowed for creating tenants.
    fn is_wildcard(&self) -> bool {
        self.username == "*" && self.key == "*"
    }
    fn is(&self, user: &str, key: &str) -> bool {
        self.username.to_lowercase() == user.to_lowercase() && self.key == key
    }
}

#[derive(Clone, Debug)]
struct Rule {
    /// `ALL` stands for every method.
    method: String,
    /// `*` stands for any text, also with slashes.
    path: String,
    who: Vec<Principal>,
}
impl Rule {
    fn parse(rule: &str, who: Vec<Principal>, from: &str) -> Result<Self> {
        let (method, path) = rule
            .split_once(':')
            .with_context(|| format!("{from}: invalid capability rule \"{rule}\" — expected \"METHOD:PATH\" format"))?;
        let method = method.to_uppercase();
        let all = ["ALL", "GET", "POST", "PUT", "DELETE", "PATCH"];
        ensure!(
            all.contains(&method.as_str()),
            "{from}: invalid method \"{method}\" in rule \"{rule}\" — expected one of {}",
            all.join(", ")
        );
        ensure!(path.starts_with('/'), "{from}: path pattern in rule \"{rule}\" must start with \"/\"");
        let parsed = Self { method, path: path.into(), who };
        for (i, p) in parsed.who.iter().enumerate() {
            let at = format!("{from}: principal #{i} in rule \"{rule}\"");
            ensure!(!p.username.is_empty(), "{at} must have a non-empty \"username\" string");
            ensure!(!p.key.is_empty(), "{at} must have a non-empty \"publicsignkey\" string");
            if p.username == "*" || p.key == "*" {
                ensure!(p.is_wildcard(), "{at} must use \"*\" for both \"username\" and \"publicsignkey\"");
                ensure!(parsed.creates_tenants(), "{at}: wildcard principal \"*\" is only allowed for POST:/system/tenants/... rules");
            }
        }
        Ok(parsed)
    }
    fn creates_tenants(&self) -> bool {
        self.method == "POST" && tenant_in(&self.path).is_some()
    }
    fn matches(&self, method: &str, path: &str) -> bool {
        let fits = match self.path.split_once('*') {
            None => self.path == path,
            Some((start, end)) => path.strip_prefix(start).is_some_and(|rest| rest.ends_with(end)),
        };
        fits && (self.method == "ALL" || self.method == method)
    }
}

/// The tenant in `/system/tenants/<id>`. Nothing may follow: whoever may create
/// tenants must not get at parts of existing ones.
pub fn tenant_in(path: &str) -> Option<&str> {
    let id = path.strip_prefix("/system/tenants/")?;
    let id = id.strip_suffix('/').unwrap_or(id);
    (!id.is_empty() && !id.contains('/')).then_some(id)
}

#[derive(Clone, Debug)]
pub struct Config {
    rules: Vec<Rule>,
    pub limits: Settings,
    /// As it is written and shown, without fields nobody knows.
    json: Value,
}
impl Default for Config {
    /// Nobody may administer anything.
    fn default() -> Self {
        Self { rules: vec![], limits: Settings::default(), json: json!({ "capabilities": {} }) }
    }
}

fn object<'a>(v: &'a Value, name: &str, from: &str) -> Result<Option<&'a Map<String, Value>>> {
    match v {
        Value::Null => Ok(None),
        Value::Object(o) => Ok(Some(o)),
        _ => bail!("{from}: \"{name}\" must be an object"),
    }
}
/// Name, check, and how to say what the check wants.
type Field<'a> = (&'a str, fn(&Value) -> bool, &'a str);
/// Copies the known fields if they are fine.
fn fields(v: &Value, name: &str, from: &str, known: &[Field]) -> Result<Option<Value>> {
    let Some(o) = object(v, name, from)? else { return Ok(None) };
    let mut out = Map::new();
    for (field, ok, must) in known {
        if let Some(v) = o.get(*field) {
            ensure!(ok(v), "{from}: \"{name}.{field}\" must be {must}");
            out.insert((*field).into(), v.clone());
        }
    }
    Ok(Some(out.into()))
}

impl Config {
    /// `from` names the source in errors.
    pub fn parse(v: &Value, from: &str) -> Result<Self> {
        ensure!(v.is_object(), "{from} must be a JSON object");
        let caps = v["capabilities"].as_object().with_context(|| format!("{from} must have a \"capabilities\" object"))?;
        let mut rules = vec![];
        for (rule, who) in caps {
            let list = who.as_array().with_context(|| format!("{from}: capability rule \"{rule}\" must map to an array of principals"))?;
            let read = |(i, p): (usize, &Value)| {
                serde_json::from_value(p.clone()).with_context(|| {
                    format!("{from}: principal #{i} in rule \"{rule}\" must have \"username\" and \"publicsignkey\" strings")
                })
            };
            rules.push((rule, Rule::parse(rule, list.iter().enumerate().map(read).collect::<Result<_>>()?, from)?));
        }
        let caps: Map<String, Value> = rules.iter().map(|(name, r)| (name.to_string(), json!(r.who))).collect();
        let mut out = json!({ "capabilities": caps });

        let positive = |v: &Value| v.as_u64().is_some_and(|n| (1..=1 << 40).contains(&n));
        let count = |v: &Value| v.as_u64().is_some();
        if object(&v["rateLimits"], "rateLimits", from)?.is_some() {
            let mut limits = Map::new();
            for name in ["system", "auth", "sync", "timestamps", "device", "global"] {
                let int = "a positive integer";
                let known: [Field; 3] = [("windowMs", positive, int), ("max", positive, int), ("dailyMax", positive, int)];
                let known = if name == "timestamps" { &known[..] } else { &known[..2] };
                if let Some(l) = fields(&v["rateLimits"][name], &format!("rateLimits.{name}"), from, known)? {
                    limits.insert(name.into(), l);
                }
            }
            out["rateLimits"] = limits.into();
        }
        let role = |v: &Value| ["peer", "hub", "spoke"].iter().any(|r| v == r);
        let cluster = fields(
            &v["cluster"],
            "cluster",
            from,
            &[("autoSync", Value::is_boolean, "a boolean"), ("role", role, "\"peer\", \"hub\" or \"spoke\"")],
        )?;
        if let Some(c) = cluster.filter(|c| c != &json!({})) {
            out["cluster"] = c;
        }
        let path = |v: &Value| v.as_str().is_some_and(|s| !s.trim().is_empty());
        let iroh = [("enabled", Value::is_boolean as fn(&Value) -> bool, "a boolean"), ("secretKeyPath", path, "a non-empty string")];
        if let Some(mut i) = fields(&v["iroh"], "iroh", from, &iroh)? {
            i["enabled"] = json!(i["enabled"] == true);
            out["iroh"] = i;
        }
        let whole = "a non-negative integer";
        let join = [
            ("maxRequestsPerIpPerHour", count as fn(&Value) -> bool, whole),
            ("maxPendingPerTenant", count, whole),
            ("maxPendingServerWide", count, whole),
        ];
        if let Some(j) = fields(&v["joinRequests"], "joinRequests", from, &join)? {
            out["joinRequests"] = j;
        }
        let limits = out.get("rateLimits").map(|l| serde_json::from_value(l.clone())).transpose()?.unwrap_or_default();
        Ok(Self { rules: rules.into_iter().map(|(_, r)| r).collect(), limits, json: out })
    }
    pub fn json(&self) -> &Value {
        &self.json
    }

    /// Whether a rule lets someone make this request. `path` is as it was sent.
    pub fn allows(&self, method: &str, path: &str, user: &str, key: &str) -> bool {
        let method = &method.to_uppercase();
        let creates = method == "POST" && tenant_in(path).is_some();
        let fits = |r: &Rule, p: &Principal| p.is(user, key) || p.is_wildcard() && creates && r.creates_tenants();
        self.rules.iter().filter(|r| r.matches(method, path)).any(|r| r.who.iter().any(|p| fits(r, p)))
    }
    /// Whether someone may do anything at all.
    pub fn knows(&self, user: &str, key: &str) -> bool {
        self.rules.iter().flat_map(|r| &r.who).any(|p| p.is(user, key) || p.is_wildcard())
    }
}

/// The file and copies of earlier versions next to it.
pub struct ConfigFile(pub PathBuf);
impl ConfigFile {
    pub fn load(&self) -> Result<Config> {
        match std::fs::read(&self.0) {
            Ok(b) => Self::parse(&b, &self.0),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(e).with_context(|| self.0.display().to_string()),
        }
    }
    fn parse(b: &[u8], file: &Path) -> Result<Config> {
        let name = file.display().to_string();
        Config::parse(&serde_json::from_slice(b).with_context(|| format!("{name} is no JSON"))?, &name)
    }
    /// Returns the name of the copy, if there was something to copy.
    pub fn replace(&self, new: &Config) -> Result<Option<String>> {
        let mut backup = None;
        if self.0.exists() {
            let name = format!("config.{}.json", iso(now_ms()).replace(':', "-"));
            std::fs::copy(&self.0, self.0.with_file_name(&name)).context("backup of config.json")?;
            backup = Some(name);
        }
        write_file(&self.0, &serde_json::to_vec_pretty(&new.json)?)?;
        Ok(backup)
    }
    /// Names and times, newest first.
    pub fn backups(&self) -> Result<Vec<(String, String)>> {
        let dir = self.0.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let mut all = vec![];
        for f in std::fs::read_dir(dir)? {
            let name = f?.file_name().to_string_lossy().into_owned();
            if let Some(at) = backup_time(&name) {
                all.push((name, at));
            }
        }
        all.sort_by(|a, b| b.1.cmp(&a.1));
        Ok(all)
    }
    /// None if there is no such file. `name` must be a backup's.
    pub fn backup(&self, name: &str) -> Result<Option<Config>> {
        ensure!(backup_time(name).is_some(), "Invalid config backup filename: {name}");
        let file = self.0.with_file_name(name);
        match std::fs::read(&file) {
            Ok(b) => Self::parse(&b, &file).map(Some),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
}

/// The time in `config.2026-01-31T10-20-30.123Z.json`; None for any other name.
pub fn backup_time(name: &str) -> Option<String> {
    let t = name.strip_prefix("config.")?.strip_suffix(".json")?;
    let shape: String = t.chars().map(|c| if c.is_ascii_digit() { '0' } else { c }).collect();
    let fits = ["0000-00-00T00-00-00Z", "0000-00-00T00-00-00.000Z"].contains(&shape.as_str());
    fits.then(|| format!("{}:{}:{}", &t[..13], &t[14..16], &t[17..]))
}

/// `2026-01-31T10:20:30.123Z`
pub fn iso(ms: i64) -> String {
    let (days, rest) = (ms.div_euclid(86_400_000), ms.rem_euclid(86_400_000));
    // Years start in March here, so that a leap day is the last day of one.
    let z = days + 719_468;
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (day, month) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let year = yoe + era * 400 + (month <= 2) as i64;
    let (h, m, s) = (rest / 3_600_000, rest / 60_000 % 60, rest / 1000 % 60);
    format!("{year:04}-{month:02}-{day:02}T{h:02}:{m:02}:{s:02}.{:03}Z", rest % 1000)
}

/// Writes all or nothing, and keeps who may read the file.
pub fn write_file(file: &Path, bytes: &[u8]) -> Result<()> {
    let mut name = file.file_name().context("no file name")?.to_os_string();
    name.push(".new");
    let new = file.with_file_name(name);
    let write = || -> std::io::Result<()> {
        use std::io::Write;
        let mut f = std::fs::File::create(&new)?;
        if let Ok(old) = std::fs::metadata(file) {
            f.set_permissions(old.permissions())?;
        }
        f.write_all(bytes)?;
        f.sync_all()?;
        std::fs::rename(&new, file)
    };
    write().with_context(|| format!("cannot write {}", file.display()))
}
