//! Scrubbing: credentials and personal data out of anything before it is
//! written to a workspace. Every recorded sample goes through here, and
//! `probe` refuses to write when something that still looks like a secret
//! survives — a committed token is unrecoverable, a re-run probe is cheap.
//!
//! Two mechanisms: structural (any key whose name says "credential" has its
//! value replaced wholesale) and textual (known token shapes and e-mail
//! addresses are replaced inside strings; e-mails deterministically per
//! input). A residual detector then flags long high-entropy tokens that
//! matched nothing.

use regex::Regex;
use serde_json::{Map, Value};
use std::collections::HashMap;

pub struct ScrubResult {
    pub value: Value,
    pub replacements: Map<String, Value>,
    pub residual: Vec<Residual>,
}

#[derive(Debug, Clone)]
pub struct Residual {
    pub path: String,
    pub sample: String,
}

impl ScrubResult {
    pub fn has_residual(&self) -> bool {
        !self.residual.is_empty()
    }
}

struct Pattern {
    name: &'static str,
    re: Regex,
    replace: &'static str,
}

fn patterns() -> Vec<Pattern> {
    let p = |name, re: &str, replace| Pattern {
        name,
        re: Regex::new(re).unwrap(),
        replace,
    };
    vec![
        p(
            "private-key",
            r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY-----.*?-----END [A-Z ]*PRIVATE KEY-----",
            "<redacted:private-key>",
        ),
        p(
            "bearer",
            r"\bBearer\s+[A-Za-z0-9\-._~+/]{16,}=*",
            "Bearer <redacted>",
        ),
        p(
            "basic",
            r"\bBasic\s+[A-Za-z0-9+/]{16,}=*",
            "Basic <redacted>",
        ),
        p(
            "jwt",
            r"\beyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\b",
            "<redacted:jwt>",
        ),
        p(
            "stripe-key",
            r"\b[srp]k_(?:live|test)_[A-Za-z0-9]{8,}\b",
            "<redacted:stripe-key>",
        ),
        p(
            "aws-access-key",
            r"\bAKIA[0-9A-Z]{16}\b",
            "<redacted:aws-key>",
        ),
        p(
            "github-token",
            r"\bgh[opsur]_[A-Za-z0-9]{20,}\b",
            "<redacted:github-token>",
        ),
        p(
            "slack-token",
            r"\bxox[abeprs]-[A-Za-z0-9-]{10,}\b",
            "<redacted:slack-token>",
        ),
        p(
            "google-api-key",
            r"\bAIza[0-9A-Za-z_-]{35}\b",
            "<redacted:google-key>",
        ),
        p(
            "pagerduty-token-header",
            r"\bToken token=[A-Za-z0-9+/_-]{8,}",
            "Token token=<redacted>",
        ),
    ]
}

fn sensitive_key() -> Regex {
    Regex::new(r"(?i)^(authorization|proxy-authorization|cookie|set-cookie|x-api-key|api[-_]?key|apikey|access[-_]?token|refresh[-_]?token|id[-_]?token|token|secret|client[-_]?secret|password|passwd|private[-_]?key|credentials?)$").unwrap()
}

/// Whether a key name (a header, a JSON key, a query parameter) says its
/// value is a credential: `authorization`, `api_key`, `token`, `password`, ...
pub fn is_sensitive_key(name: &str) -> bool {
    sensitive_key().is_match(name)
}

fn email() -> Regex {
    Regex::new(r"\b([A-Za-z0-9._%+-]+)@([A-Za-z0-9.-]+\.[A-Za-z]{2,})\b").unwrap()
}

fn safe_email_domain(domain: &str) -> bool {
    Regex::new(r"(?i)(^|\.)(example\.(com|org|net|test)|test|invalid|localhost)$")
        .unwrap()
        .is_match(domain)
}

fn looks_like_secret(s: &str) -> bool {
    let residual = Regex::new(r"^[A-Za-z0-9+/=_-]{32,}$").unwrap();
    if !residual.is_match(s) {
        return false;
    }
    let all_digits = s.chars().all(|c| c.is_ascii_digit());
    let hex32 = Regex::new(r"(?i)^[a-f0-9]{32,}$").unwrap().is_match(s);
    let upper_snake = Regex::new(r"^[A-Z_]+$").unwrap().is_match(s);
    if all_digits || (!hex32 && upper_snake) {
        return false;
    }
    let classes = [
        s.chars().any(|c| c.is_ascii_lowercase()),
        s.chars().any(|c| c.is_ascii_uppercase()),
        s.chars().any(|c| c.is_ascii_digit()),
    ]
    .iter()
    .filter(|&&b| b)
    .count();
    classes >= 2 || Regex::new(r"(?i)^[a-f0-9]{40,}$").unwrap().is_match(s)
}

struct State {
    replacements: Map<String, Value>,
    residual: Vec<Residual>,
    emails: HashMap<String, String>,
    extra: Vec<Regex>,
    patterns: Vec<Pattern>,
    sensitive: Regex,
    email: Regex,
}

impl State {
    fn bump(&mut self, name: &str, n: u64) {
        let prev = self
            .replacements
            .get(name)
            .and_then(Value::as_u64)
            .unwrap_or(0);
        self.replacements
            .insert(name.to_string(), Value::from(prev + n));
    }
}

/// Scrub a JSON value (any shape); returns a new value plus what was replaced.
pub fn scrub(value: &Value, extra: &[Regex], path: &str) -> ScrubResult {
    let mut state = State {
        replacements: Map::new(),
        residual: Vec::new(),
        emails: HashMap::new(),
        extra: extra.to_vec(),
        patterns: patterns(),
        sensitive: sensitive_key(),
        email: email(),
    };
    let out = walk(value, path, &mut state, false);
    ScrubResult {
        value: out,
        replacements: state.replacements,
        residual: state.residual,
    }
}

fn walk(v: &Value, path: &str, state: &mut State, under_sensitive: bool) -> Value {
    match v {
        Value::Null => Value::Null,
        Value::String(s) => Value::String(scrub_string(s, path, state, under_sensitive)),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .enumerate()
                .map(|(i, item)| walk(item, &format!("{}[{}]", path, i), state, under_sensitive))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = Map::new();
            for (key, item) in map {
                let child_path = format!("{}.{}", path, key);
                let is_sensitive = state.sensitive.is_match(key);
                if is_sensitive && !item.is_null() && !item.is_object() && !item.is_array() {
                    let lower = key.to_lowercase();
                    state.bump(&format!("key:{}", lower), 1);
                    out.insert(key.clone(), Value::String(format!("<redacted:{}>", lower)));
                    continue;
                }
                out.insert(
                    key.clone(),
                    walk(item, &child_path, state, under_sensitive || is_sensitive),
                );
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn scrub_string(s: &str, path: &str, state: &mut State, under_sensitive: bool) -> String {
    let mut out = s.to_string();
    let pats = std::mem::take(&mut state.patterns);
    for p in &pats {
        let count = p.re.find_iter(&out).count() as u64;
        if count > 0 {
            state.bump(p.name, count);
            out = p.re.replace_all(&out, p.replace).to_string();
        }
    }
    state.patterns = pats;
    let extras = std::mem::take(&mut state.extra);
    for re in &extras {
        let count = re.find_iter(&out).count() as u64;
        if count > 0 {
            state.bump(&format!("extra:{}", re.as_str()), count);
            out = re.replace_all(&out, "<redacted>").to_string();
        }
    }
    state.extra = extras;

    let email_re = state.email.clone();
    let mut replaced = String::with_capacity(out.len());
    let mut last = 0;
    for m in email_re.captures_iter(&out) {
        let whole = m.get(0).unwrap();
        replaced.push_str(&out[last..whole.start()]);
        let domain = &m[2];
        if safe_email_domain(domain) {
            replaced.push_str(whole.as_str());
        } else {
            let key = whole.as_str().to_string();
            let n = state.emails.len() + 1;
            let placeholder = state
                .emails
                .entry(key)
                .or_insert_with(|| format!("person{}@example.test", n))
                .clone();
            state.bump("email", 1);
            replaced.push_str(&placeholder);
        }
        last = whole.end();
    }
    replaced.push_str(&out[last..]);
    out = replaced;

    if under_sensitive && out == s && !out.is_empty() {
        state.bump("sensitive-context", 1);
        return "<redacted>".to_string();
    }
    let is_url = Regex::new(r"(?i)^https?://").unwrap().is_match(&out);
    if !is_url && !out.contains('/') && looks_like_secret(&out) {
        let chars: Vec<char> = out.chars().collect();
        let head: String = chars.iter().take(6).collect();
        let tail: String = chars
            .iter()
            .rev()
            .take(4)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        state.residual.push(Residual {
            path: path.to_string(),
            sample: format!("{}…{} ({} chars)", head, tail, chars.len()),
        });
    }
    out
}

// ── the credential ───────────────────────────────────────────────────────────

/// The credential AUTH_EXPR names, and every spelling of its value a sample
/// or an output line could carry: raw, percent-encoded (either hex case),
/// form-encoded (`+` for a space) and JSON-escaped.
pub struct Secret {
    name: Option<String>,
    value: Option<String>,
    forms: Vec<String>,
    patterns: Vec<Regex>,
}

/// The shortest credential whose value is used as a scrub pattern. A
/// shorter one (no real API token is) would redact unrelated text wherever
/// its characters happened to occur, so it is matched only where it is
/// sent: a header whose whole value is the credential, or a scheme word and
/// the credential. Anywhere else in a header it is a residual, which refuses
/// the sample unless `--allow-residual`.
pub const MIN_PATTERN_LEN: usize = 8;

impl Secret {
    /// An empty value is no credential at all.
    pub fn new(name: Option<String>, value: Option<String>) -> Secret {
        let value = value.filter(|v| !v.is_empty());
        let mut forms: Vec<String> = Vec::new();
        if let Some(v) = value
            .as_ref()
            .filter(|v| v.chars().count() >= MIN_PATTERN_LEN)
        {
            let pct = |upper: bool| -> String {
                v.bytes()
                    .map(|b| {
                        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                            (b as char).to_string()
                        } else if upper {
                            format!("%{:02X}", b)
                        } else {
                            format!("%{:02x}", b)
                        }
                    })
                    .collect()
            };
            let json = serde_json::to_string(v).unwrap_or_default();
            let json = json[1..json.len().saturating_sub(1).max(1)].to_string();
            for f in [
                v.clone(),
                pct(true),
                pct(false),
                url::form_urlencoded::byte_serialize(v.as_bytes()).collect::<String>(),
                json.clone(),
                json.replace('/', "\\/"),
            ] {
                if !f.is_empty() && !forms.contains(&f) {
                    forms.push(f);
                }
            }
        }
        // Longest first, so a form never leaves part of a longer one behind.
        forms.sort_by_key(|f| std::cmp::Reverse(f.len()));
        let patterns = forms
            .iter()
            .filter_map(|f| Regex::new(&regex::escape(f)).ok())
            .collect();
        Secret {
            name,
            value,
            forms,
            patterns,
        }
    }

    /// The variable's name, only when its value was at hand to replace.
    pub fn known_name(&self) -> Option<&str> {
        self.value.as_ref().and(self.name.as_deref())
    }

    pub fn template(&self) -> Option<String> {
        self.known_name().map(|n| format!("{{$env.{}}}", n))
    }

    pub fn redact(&self, text: &str) -> String {
        let mut out = text.to_string();
        for f in &self.forms {
            out = out.replace(f.as_str(), "<redacted>");
        }
        out
    }

    pub fn found_in(&self, text: &str) -> bool {
        self.forms.iter().any(|f| text.contains(f.as_str()))
    }
}

/// What scrubbing one exchange produced, beyond the scrubbed values.
#[derive(Default)]
pub struct Scrubbed {
    pub replacements: serde_json::Map<String, Value>,
    pub residual: Vec<Residual>,
}

impl Scrubbed {
    pub fn bump(&mut self, key: &str, n: u64) {
        let prev = self
            .replacements
            .get(key)
            .and_then(Value::as_u64)
            .unwrap_or(0);
        self.replacements
            .insert(key.to_string(), Value::from(prev + n));
    }

    /// `scrub::scrub` with the credential's spellings as extra patterns. The
    /// scrubber counts an extra pattern under `extra:<pattern>`, and the
    /// pattern is the credential, so the count is kept as `credential`.
    pub fn value(&mut self, v: &Value, secret: &Secret, path: &str) -> Value {
        let r = scrub(v, &secret.patterns, path);
        for (k, n) in r.replacements {
            let key = if k.starts_with("extra:") {
                "credential".to_string()
            } else {
                k
            };
            self.bump(&key, n.as_u64().unwrap_or(0));
        }
        self.residual.extend(r.residual);
        r.value
    }

    /// Name/value pairs (a query string, a form body), decoded: a value equal
    /// to the credential becomes its `{$env.NAME}` template, a value whose
    /// key names a credential is redacted, and every other value goes
    /// through the scrubber.
    pub fn pairs(
        &mut self,
        pairs: Vec<(String, String)>,
        secret: &Secret,
        path: &str,
    ) -> Vec<(String, String)> {
        pairs
            .into_iter()
            .map(|(k, v)| {
                if secret.value.as_deref() == Some(v.as_str()) {
                    if let Some(t) = secret.template() {
                        self.bump("credential", 1);
                        return (k, t);
                    }
                }
                if is_sensitive_key(&k) && !v.is_empty() {
                    let lower = k.to_lowercase();
                    self.bump(&format!("key:{}", lower), 1);
                    return (k, format!("<redacted:{}>", lower));
                }
                let scrubbed =
                    self.value(&Value::from(v.as_str()), secret, &format!("{}.{}", path, k));
                (k, scrubbed.as_str().unwrap_or("").to_string())
            })
            .collect()
    }

    /// A URL: its path through the scrubber, its query pair by pair.
    pub fn url(&mut self, raw: &str, secret: &Secret) -> String {
        let Ok(parsed) = url::Url::parse(raw) else {
            return self
                .value(&Value::from(raw), secret, "$.url")
                .as_str()
                .unwrap_or("")
                .to_string();
        };
        let path = self
            .value(&Value::from(parsed.path()), secret, "$.url.path")
            .as_str()
            .unwrap_or("")
            .to_string();
        let mut out = format!("{}{}", parsed.origin().ascii_serialization(), path);
        if parsed.query().is_some() {
            let pairs: Vec<(String, String)> = parsed
                .query_pairs()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
            let pairs = self.pairs(pairs, secret, "$.url.query");
            let mut ser = url::form_urlencoded::Serializer::new(String::new());
            for (k, v) in &pairs {
                ser.append_pair(k, v);
            }
            out.push('?');
            out.push_str(&ser.finish());
        }
        out
    }

    /// Request headers, name to value: the credential in a value becomes its
    /// `{$env.NAME}` template, the whole map goes through the scrubber
    /// (which redacts an `Authorization` value wholesale), and then a header
    /// that held only a scheme word and the credential gets its template
    /// back, so `fixtures` writes a matcher a test credential satisfies. A
    /// sensitive header that did not hold the known credential stays
    /// redacted.
    pub fn headers(
        &mut self,
        headers: Vec<(String, String)>,
        secret: &Secret,
        path: &str,
    ) -> Value {
        let mut map = Map::new();
        let mut templated: Vec<(String, String)> = Vec::new();
        for (name, value) in headers {
            let mut v = value;
            if let (Some(t), Some(c)) = (secret.template(), &secret.value) {
                let short = c.chars().count() < MIN_PATTERN_LEN;
                let whole = v == *c
                    || v.strip_suffix(c.as_str())
                        .is_some_and(|before| scheme_word(before));
                if short && whole {
                    let before = &v[..v.len() - c.len()];
                    v = format!("{}{}", before, t);
                    templated.push((name.clone(), v.clone()));
                } else if short && v.contains(c.as_str()) {
                    self.residual.push(Residual {
                        path: format!("{}.{}", path, name),
                        sample: format!(
                            "a credential shorter than {} characters, in a header that is not just a scheme word and the credential",
                            MIN_PATTERN_LEN
                        ),
                    });
                } else if !short && v.contains(c.as_str()) {
                    v = v.replace(c.as_str(), &t);
                    templated.push((name.clone(), v.clone()));
                }
            }
            map.insert(name, Value::from(v));
        }
        let mut out = self.value(&Value::Object(map), secret, path);
        if let (Some(n), Some(h)) = (secret.known_name(), out.as_object_mut()) {
            for (name, t) in &templated {
                // A header that is more than a scheme word and the
                // credential keeps the template alone: whatever else it
                // held is not restored.
                let kept = if credential_template(t, n) {
                    t.clone()
                } else {
                    format!("{{$env.{}}}", n)
                };
                h.insert(name.clone(), Value::from(kept));
            }
        }
        out
    }
}

/// Whether a recorded value carries a scrubber's redaction marker
/// (`<redacted>`, `<redacted:authorization>`, `Bearer <redacted>`): a value
/// no real request sends, so a matcher demanding it can never match.
pub fn is_redacted(value: &str) -> bool {
    value.contains("<redacted")
}

/// The scheme word a credential header keeps before its `{$env.NAME}`
/// (`token `, `Bearer `, `Basic `): restored after the structural scrub,
/// which redacts every `Authorization` value wholesale, so `fixtures` can
/// still tell a credential matcher from a literal one. Only a bare word of
/// letters and hyphens followed by one space, and nothing after the
/// template; anything else in the header (`key=… token={$env.X}`) could be
/// another secret, so such a header is stored as the template alone.
pub fn credential_template(templated: &str, var: &str) -> bool {
    let t = format!("{{$env.{}}}", var);
    match templated.strip_suffix(&t) {
        Some(before) => !before.contains(&t) && (before.is_empty() || scheme_word(before)),
        None => false,
    }
}

/// A bare scheme word and one space (`Bearer `), nothing that looks like a
/// secret.
fn scheme_word(before: &str) -> bool {
    Regex::new(r"^[A-Za-z][A-Za-z-]{0,19} $")
        .unwrap()
        .is_match(before)
        && !looks_like_secret(before.trim_end())
}

/// Every spelling of `v` a sample or an output line could carry: raw,
/// percent-encoded (either hex case), form-encoded (`+` for a space) and
/// JSON-escaped with and without `\/`; empty spellings left out, longest
/// first.
pub fn spellings(v: &str) -> Vec<String> {
    Secret::new(None, Some(v.to_string())).forms
}
