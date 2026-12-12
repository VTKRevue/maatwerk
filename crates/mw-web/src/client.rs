//! What the page tells about itself (web extras phase C, `docs/agents/web-c.md`), the pure parts: the browser and
//! the system from the user agent, the audio measurements of a problem report, the body of the anonymous session
//! summary (`api/statistiek`). The browser side is `web/report.rs` and `web/stats.rs`.

use serde_json::{Value, json};

/// "Firefox 159", "Chrome 160", "Edge 140", "Safari 17", "Opera 110"; else "Andere".
pub fn browser_name(ua: &str) -> String {
    // Order matters: Edge and Opera also say Chrome, Chrome also says Safari.
    for (token, name) in [
        ("Edg/", "Edge"),
        ("OPR/", "Opera"),
        ("Firefox/", "Firefox"),
        ("Chrome/", "Chrome"),
        ("CriOS/", "Chrome"),
        ("FxiOS/", "Firefox"),
    ] {
        if let Some(v) = version_after(ua, token) {
            return format!("{name} {v}");
        }
    }
    if ua.contains("Safari/")
        && let Some(v) = version_after(ua, "Version/")
    {
        return format!("Safari {v}");
    }
    "Andere".to_owned()
}

/// The major version after `token` ("Firefox/159.0" → "159").
fn version_after(ua: &str, token: &str) -> Option<String> {
    let rest = &ua[ua.find(token)? + token.len()..];
    let v: String = rest.chars().take_while(char::is_ascii_digit).collect();
    (!v.is_empty()).then_some(v)
}

/// "Windows", "macOS", "Linux", "ChromeOS", "Android", "iOS"; else "Ander".
pub fn system_name(ua: &str) -> &'static str {
    if ua.contains("Android") {
        "Android"
    } else if ua.contains("iPhone") || ua.contains("iPad") {
        "iOS"
    } else if ua.contains("CrOS") {
        "ChromeOS"
    } else if ua.contains("Windows") {
        "Windows"
    } else if ua.contains("Mac OS X") || ua.contains("Macintosh") {
        "macOS"
    } else if ua.contains("Linux") || ua.contains("X11") {
        "Linux"
    } else {
        "Ander"
    }
}

/// "1920×1080@1", "1440×900@2", "1366×768@1,25".
pub fn screen_text(width: f64, height: f64, dpr: f64) -> String {
    let dpr = format!("{:.2}", (dpr * 100.0).round() / 100.0);
    let dpr = dpr.trim_end_matches('0').trim_end_matches('.').replace('.', ",");
    format!("{width:.0}×{height:.0}@{dpr}")
}

/// The audio worker's `stats` messages (one per second, oldest first) per minute, for a problem report: new
/// underruns, the worker's highest load, its longest pump, the ring's lowest fill and its target.
pub fn per_minute(stats: &[Value]) -> Vec<Value> {
    let f = |v: &Value, k: &str| v.get(k).and_then(Value::as_f64);
    let mut out = Vec::new();
    let mut before = stats.first().and_then(|v| f(v, "underruns"));
    for chunk in stats.chunks(60) {
        let max = |k: &str| chunk.iter().filter_map(|v| f(v, k)).reduce(f64::max);
        let min = |k: &str| chunk.iter().filter_map(|v| f(v, k)).reduce(f64::min);
        let last = chunk.last().and_then(|v| f(v, "underruns"));
        let new = match (before, last) {
            (Some(a), Some(b)) => Some((b - a).max(0.0)),
            _ => None,
        };
        before = last.or(before);
        let r = |x: Option<f64>| x.map(|x| (x * 10.0).round() / 10.0);
        out.push(json!({
            "seconden": chunk.len(),
            "haperingen": new,
            "belasting_max_pct": r(max("busyPct")),
            "langste_pomp_ms": r(max("worstMs")),
            "laagste_buffer_ms": r(min("minFillMs")),
            "buffer_frames": max("ringFrames"),
        }));
    }
    out
}

/// What the page knows about itself, the session's parts of `api/statistiek`.
#[derive(Debug, Clone, Default)]
pub struct Page {
    pub session: String,
    pub csrf: String,
    pub version: String,
    pub browser: String,
    pub system: String,
    pub screen: String,
    /// The worklet's underruns since the page loaded.
    pub dropouts: u64,
    /// The finished song loads (ms from the request until the song was in the engine).
    pub loads_ms: Vec<u64>,
}

/// The body of `POST api/statistiek` (the contract's fields; `csrf` in the body: `navigator.sendBeacon` cannot
/// set the header). At most 100 load times, the newest.
pub fn stats_body(page: &Page, usage: &maatwerk::usage::Summary) -> Value {
    let skip = page.loads_ms.len().saturating_sub(100);
    json!({
        "sessie": page.session,
        "csrf": page.csrf,
        "versie": page.version,
        "browser": page.browser,
        "systeem": page.system,
        "scherm": page.screen,
        "duur_s": usage.duur_s,
        "actief_s": usage.actief_s,
        "speel_s": usage.speel_s,
        "nummers": usage.nummers,
        "haperingen": page.dropouts,
        "laadtijden_ms": &page.loads_ms[skip..],
        "tellers": usage.tellers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browsers_and_systems_from_their_user_agents() {
        let cases = [
            (
                "Mozilla/5.0 (X11; Linux x86_64; rv:159.0) Gecko/20100101 Firefox/159.0",
                "Firefox 159",
                "Linux",
            ),
            (
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/160.0.0.0 \
                 Safari/537.36",
                "Chrome 160",
                "Windows",
            ),
            (
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 \
                 Safari/537.36 Edg/140.0.3485.54",
                "Edge 140",
                "Windows",
            ),
            (
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) \
                 Version/17.4 Safari/605.1.15",
                "Safari 17",
                "macOS",
            ),
            ("curl/8.0", "Andere", "Ander"),
        ];
        for (ua, browser, system) in cases {
            assert_eq!(browser_name(ua), browser, "{ua}");
            assert_eq!(system_name(ua), system, "{ua}");
        }
        assert_eq!(screen_text(1920.0, 1080.0, 1.0), "1920×1080@1");
        assert_eq!(screen_text(1366.0, 768.0, 1.25), "1366×768@1,25");
    }

    #[test]
    fn the_audio_measurements_per_minute() {
        let stats: Vec<Value> = (0..90)
            .map(|s| {
                json!({ "underruns": if s < 70 { 2 } else { 5 }, "busyPct": f64::from(s % 10), "worstMs": 3.0,
                         "minFillMs": 40.0 - f64::from(s % 7), "ringFrames": 2048 })
            })
            .collect();
        let m = per_minute(&stats);
        assert_eq!(m.len(), 2);
        assert_eq!(m[0]["seconden"], 60);
        assert_eq!(m[0]["haperingen"], 0.0);
        assert_eq!(m[1]["haperingen"], 3.0);
        assert_eq!(m[0]["belasting_max_pct"], 9.0);
        assert_eq!(m[0]["laagste_buffer_ms"], 34.0);
    }

    #[test]
    fn the_session_summary_has_the_contracts_fields() {
        let page = Page {
            session: "abcdef0123456789".into(),
            csrf: "tok".into(),
            version: "0.6.0".into(),
            browser: "Firefox 159".into(),
            system: "Linux".into(),
            screen: "1920×1080@1".into(),
            dropouts: 3,
            loads_ms: (0..120).collect(),
        };
        let usage = maatwerk::usage::Summary {
            duur_s: 600,
            actief_s: 300,
            speel_s: 200,
            nummers: 2,
            tellers: [("eq", 2), ("loop", 5)].into_iter().collect(),
        };
        let b = stats_body(&page, &usage);
        let keys: Vec<&str> = b.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            [
                "sessie",
                "csrf",
                "versie",
                "browser",
                "systeem",
                "scherm",
                "duur_s",
                "actief_s",
                "speel_s",
                "nummers",
                "haperingen",
                "laadtijden_ms",
                "tellers"
            ]
        );
        assert_eq!(b["laadtijden_ms"].as_array().unwrap().len(), 100);
        assert_eq!(b["laadtijden_ms"][0], 20);
        assert_eq!(b["tellers"], json!({ "eq": 2, "loop": 5 }));
        assert_eq!(b["haperingen"], 3);
    }
}
