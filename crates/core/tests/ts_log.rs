//! Counterpart of the TypeScript suite Logging.
use anyhow::anyhow;
use mindoodb_core::lock::Mutex;
use mindoodb_core::log::*;
use serde_json::json;
use std::sync::Arc;

const PEM: &str = "-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSj...\n-----END PRIVATE KEY-----";
const JWT: &str = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IkpvaG4gRG9lIiwiaWF0IjoxNTE2MjM5MDIyfQ.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";
const LEVELS: [Level; 5] = [Level::Error, Level::Warn, Level::Info, Level::Debug, Level::Trace];

type Lines = Arc<Mutex<Vec<(Level, String)>>>;
fn logger(level: Level, context: &str) -> (Logger, Lines) {
    let lines = Lines::default();
    let to = lines.clone();
    (Logger::new(level, context).to(move |l, line| to.lock().unwrap().push((l, line.into()))), lines)
}
fn all_levels(l: &Logger) {
    LEVELS.iter().for_each(|level| l.write(*level, "Test", &[]));
}
fn taken(lines: &Lines) -> Vec<(Level, String)> {
    std::mem::take(&mut lines.lock().unwrap())
}
/// The line for one value beside a message.
fn beside(value: &dyn Loggable) -> String {
    let (l, lines) = logger(Level::Info, "");
    l.info("Value:", &[value]);
    taken(&lines).remove(0).1
}

// ts: Logging › should have correct enum values
// ts: Logging › should parse valid log levels (lowercase)
// ts: Logging › should parse valid log levels (uppercase)
// ts: Logging › should parse valid log levels (mixed case)
// ts: Logging › should trim whitespace
// ts: Logging › should default to INFO for invalid levels
#[test]
fn names_of_levels() {
    for (i, level) in LEVELS.into_iter().enumerate() {
        assert_eq!(level as usize, i);
        assert_eq!((Level::parse(level.name()), Level::parse(&level.name().to_lowercase())), (level, level));
    }
    let odd = ["Error", "WaRn", "InFo", "  error  ", "\tdebug\n", "invalid", "", "unknown"].map(Level::parse);
    use Level::*;
    assert_eq!(odd, [Error, Warn, Info, Error, Debug, Info, Info, Info]);
}

// ts: Logging › should read from process.env in Node.js
// ts: Logging › should read from localStorage in browser
// ts: Logging › should prefer process.env over localStorage
// ts: Logging › should default to INFO when neither is set
#[test]
fn where_the_level_comes_from() {
    assert_eq!(Level::choose(Some("DEBUG"), None), Level::Debug);
    assert_eq!(Level::choose(None, Some("TRACE")), Level::Trace);
    assert_eq!(Level::choose(Some("WARN"), Some("DEBUG")), Level::Warn);
    assert_eq!(Level::choose(None, None), Level::Info);
}

// ts: Logging › should log ERROR messages at ERROR level
// ts: Logging › should not log WARN messages when level is ERROR
// ts: Logging › should log ERROR and WARN messages at WARN level
// ts: Logging › should log all levels at TRACE level
// ts: Logging › should use correct console methods
// ts: Logging › should return true for levels at or below current level
// ts: Logging › should return true for all levels at TRACE
// ts: Logging › should return false for all levels above ERROR at ERROR level
// ts: Logging › should maintain log level in child loggers
#[test]
fn as_much_as_wanted() {
    for (i, level) in LEVELS.into_iter().enumerate() {
        let (l, lines) = logger(level, "");
        for l in [l.child("Part"), l] {
            all_levels(&l);
            let seen: Vec<Level> = taken(&lines).into_iter().map(|(l, _)| l).collect();
            assert_eq!(seen, LEVELS[..=i]);
            assert!(LEVELS.iter().all(|l2| l.is_enabled(*l2) == (*l2 <= level)));
        }
    }
    let (l, lines) = logger(Level::Trace, "");
    l.error("a", &[]);
    l.warn("b", &[]);
    l.info("c", &[]);
    l.debug("d", &[]);
    l.trace("e", &[]);
    assert_eq!(taken(&lines).iter().map(|l| l.0).collect::<Vec<_>>(), LEVELS);
}

// ts: Logging › should include context in log prefix
// ts: Logging › should create child logger with extended context
// ts: Logging › should handle nested child loggers
// ts: Logging › should handle empty context
// ts: Logging › should handle empty messages
// ts: Logging › should handle multiple arguments
#[test]
fn what_a_line_looks_like() {
    let (root, lines) = logger(Level::Info, "Root");
    root.info("Test message", &[]);
    root.child("Child").info("Test message", &[]);
    root.child("Level1").child("Level2").info("Message", &[&"arg1", &json!(42), &json!({ "key": "value" })]);
    let (none, others) = logger(Level::Info, "");
    none.info("Test message", &[]);
    none.child("Child").info("", &[]);
    let texts = |l| taken(l).into_iter().map(|(_, t)| t).collect::<Vec<_>>();
    assert_eq!(
        texts(&lines),
        ["[INFO][Root] Test message", "[INFO][Root.Child] Test message", "[INFO][Root.Level1.Level2] Message arg1 42 {\"key\":\"value\"}"]
    );
    assert_eq!(texts(&others), ["[INFO] Test message", "[INFO][Child] "]);
}

// ts: Logging › should sanitize PEM keys
// ts: Logging › should sanitize JWT tokens
// ts: Logging › should sanitize long base64 strings
// ts: Logging › should sanitize passwords in strings
// ts: Logging › should not sanitize normal strings
// ts: Logging › should maintain sanitization setting in child loggers
// ts: Logging › should allow disabling sanitization
#[test]
fn nothing_secret() {
    assert_eq!(beside(&PEM), "[INFO] Value: [REDACTED: Key]");
    assert_eq!(beside(&JWT), "[INFO] Value: [REDACTED: Token]");
    assert_eq!(beside(&"a".repeat(250)), "[INFO] Value: [REDACTED: Encrypted Data]");
    assert_eq!(beside(&"mypassword123"), "[INFO] Value: [REDACTED: Password]");
    assert_eq!(beside(&"secretPWD"), "[INFO] Value: [REDACTED: Password]");
    for text in ["This is a normal log message", "a.b.c", &format!("{} www.example-company.com", "x ".repeat(80))] {
        assert_eq!(beside(&text), format!("[INFO] Value: {text}"));
    }
    let (l, lines) = logger(Level::Info, "");
    l.child("Child").info("Key:", &[&PEM]);
    l.unredacted().child("Child").info("Key:", &[&PEM]);
    let lines = taken(&lines);
    assert_eq!((lines[0].1.as_str(), &lines[1].1), ("[INFO][Child] Key: [REDACTED: Key]", &format!("[INFO][Child] Key: {PEM}")));
}

// ts: Logging › should sanitize strings in objects
// ts: Logging › should sanitize strings in arrays
// ts: Logging › should preserve non-string values
#[test]
fn within_values() {
    let v = json!({ "key": PEM, "normal": "normal value", "n": 42, "b": true, "none": null, "list": [1, "normal", PEM, { "deep": JWT }] });
    let expected = json!({
        "key": "[REDACTED: Key]", "normal": "normal value", "n": 42, "b": true, "none": null,
        "list": [1, "normal", "[REDACTED: Key]", { "deep": "[REDACTED: Token]" }],
    });
    assert_eq!(redact_json(&v), expected);
    assert_eq!(beside(&v), format!("[INFO] Value: {expected}"));
}

// ts: Logging › should preserve Error structure
// ts: Logging › should sanitize sensitive data in error messages
// ts: Logging › should preserve stack trace structure
// ts: Logging › should sanitize sensitive data in stack traces
// ts: Logging › should preserve custom error properties
#[test]
fn errors_with_their_reasons() {
    let e = anyhow!("Key: {PEM}").context("while reading\nToken: ".to_string() + JWT).context("Test error");
    let line = beside(&e);
    assert!(line.starts_with("[INFO] Value: Test error: while reading\n[REDACTED: Token]: "), "{line}");
    assert!(line.contains("[REDACTED: Key]") && !line.contains("BEGIN PRIVATE KEY") && !line.contains(JWT));
}

// ts: Logging › should show actual call site in stack trace for ERROR level (browser)
// ts: Logging › should show actual call site in stack trace for DEBUG level (browser)
// ts: Logging › should not include MindooLogger.log in extracted stack trace
// ts: Logging › should work normally in Node.js environment (no window)
#[test]
fn where_it_was_written() {
    let (l, lines) = logger(Level::Trace, "");
    let place = |n: u32| format!("\n  at {}:{n}", file!());
    let here = line!();
    l.error("Test error message", &[]);
    l.debug("Test debug message", &[]);
    l.warn("Test warning", &[]);
    let texts: Vec<String> = taken(&lines).into_iter().map(|(_, t)| t).collect();
    let expected = [
        format!("[ERROR] Test error message{}", place(here + 1)),
        format!("[DEBUG] Test debug message{}", place(here + 2)),
        "[WARN] Test warning".into(),
    ];
    assert_eq!(texts, expected);
    // The one of the program.
    mindoodb_core::log!(Trace, "nobody {}", "asked for this");
}
