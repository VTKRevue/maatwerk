//! Support for the band members (phase 4a step 4; DESIGN "Changes in 0.4.0" step 4): the GitHub repo the build
//! comes from, "Probleem melden…" (the new-issue link), the update check and the manual's link. The UI is in
//! `ui::support`.
//!
//! The repo is the build-time `MAATWERK_REPO` (`owner/name`); unset (the laptop build) there is no GitHub button,
//! no update check and no manual link. The update check runs `curl` (built into Windows 10+): no HTTP/TLS crate in
//! the binary (§13).

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

/// The GitHub repo of this build (`MAATWERK_REPO`, e.g. "owner/maatwerk"), if set and well-formed.
pub fn build_repo() -> Option<String> {
    option_env!("MAATWERK_REPO").and_then(valid_repo)
}

/// `owner/name` with only letters, digits, `-`, `_` and `.` in both parts.
pub fn valid_repo(s: &str) -> Option<String> {
    let s = s.trim();
    let (owner, name) = s.split_once('/')?;
    let ok = |p: &str| {
        !p.is_empty() && (p.chars()).all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    (ok(owner) && ok(name)).then(|| s.to_owned())
}

/// This build's version (`CARGO_PKG_VERSION`).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The operating system in words ("Windows", "Linux", "macOS").
pub fn os_name() -> &'static str {
    match std::env::consts::OS {
        "windows" => "Windows",
        "linux" => "Linux",
        "macos" => "macOS",
        other => other,
    }
}

/// The manual on GitHub.
pub fn manual_url(repo: &str) -> String {
    format!("https://github.com/{repo}/blob/main/docs/handleiding.md")
}

/// The new-issue page with a short Dutch template: version, operating system, what you did, what happened, and
/// where the report goes (`report`: its file name). No name or e-mail address.
pub fn issue_url(repo: &str, report: &str) -> String {
    let title = "Probleem: ";
    let body = format!(
        "Versie: Maatwerk {VERSION} ({})\nBesturingssysteem: {} ({})\n\nWat deed je?\n\n\nWat gebeurde er?\n\n\n\
         Sleep het rapport ({report}) in dit venster.\n",
        crate::diag::report::COMMIT,
        os_name(),
        std::env::consts::ARCH,
    );
    format!(
        "https://github.com/{repo}/issues/new?title={}&body={}",
        encode(title),
        encode(&body)
    )
}

/// Percent-encodes everything but the unreserved characters (RFC 3986), byte by byte (UTF-8).
pub fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

// ------------------------------------------------------------------------------------------ update check

/// Once a day at most.
pub const CHECK_EVERY_S: u64 = 24 * 3600;

/// A release on GitHub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// "0.7.0" (the tag without its `v`).
    pub version: String,
    /// The release page (`html_url`).
    pub url: String,
}

/// `v1.2.3` / `1.2.3` / `1.2` → (1, 2, 3) / (1, 2, 0); a pre-release or build suffix (`-rc1`, `+x`) is ignored.
pub fn parse_version(s: &str) -> Option<(u64, u64, u64)> {
    let s = s.trim();
    let s = s.strip_prefix(['v', 'V']).unwrap_or(s);
    let core = s.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().map_or(Some(0), |p| p.parse().ok())?;
    let patch = parts.next().map_or(Some(0), |p| p.parse().ok())?;
    parts.next().is_none().then_some((major, minor, patch))
}

/// `a` is a newer version than `b` (both as [`parse_version`] reads them; unreadable = not newer).
pub fn is_newer(a: &str, b: &str) -> bool {
    matches!((parse_version(a), parse_version(b)), (Some(a), Some(b)) if a > b)
}

/// The release in the answer of `GET /repos/<repo>/releases/latest`: `tag_name` and `html_url` (an https link on
/// github.com).
pub fn parse_release(json: &str) -> Option<Release> {
    let v: Value = serde_json::from_str(json).ok()?;
    let tag = v.get("tag_name")?.as_str()?;
    let (a, b, c) = parse_version(tag)?;
    let url = v.get("html_url")?.as_str()?;
    url.starts_with("https://github.com/").then(|| Release {
        version: format!("{a}.{b}.{c}"),
        url: url.to_owned(),
    })
}

/// The latest release of `repo`, via `curl` (`program`: "curl", tests a stand-in). Any failure (no curl, no
/// network, no release, a bad answer) is an error, which the caller only logs.
pub fn fetch_latest(program: &Path, repo: &str) -> anyhow::Result<Release> {
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let mut cmd = Command::new(program);
    cmd.args([
        "-fsSL",
        "--max-time",
        "5",
        "-H",
        "Accept: application/vnd.github+json",
        &url,
    ])
    .stdin(std::process::Stdio::null());
    crate::analysis::worker::no_console(&mut cmd);
    let out = cmd
        .output()
        .map_err(|e| anyhow::anyhow!("{} niet gestart: {e}", program.display()))?;
    if !out.status.success() {
        anyhow::bail!(
            "{} {}: {}",
            program.display(),
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    parse_release(&String::from_utf8_lossy(&out.stdout))
        .ok_or_else(|| anyhow::anyhow!("geen versie in het antwoord van GitHub"))
}

/// The update check's part of `sessie.json` (`"update"`): when it last ran, what it found, what "Later" hid.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct UpdateState {
    /// The last check (RFC 3339, UTC).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked: Option<String>,
    /// The newest version found ("0.7.0") and its page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// "Later" was clicked on this version: only a newer one shows again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub later: Option<String>,
    /// Unknown fields, kept.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, Value>,
}

impl UpdateState {
    /// A check is due: never checked, or more than a day ago (or a clock that went back).
    pub fn due(&self, now: u64) -> bool {
        match self.checked.as_deref().and_then(crate::sessie::parse_rfc3339) {
            Some(t) => now < t || now - t >= CHECK_EVERY_S,
            None => true,
        }
    }

    /// The release to offer: the newest found, if it is newer than this build and than what "Later" hid.
    pub fn offer(&self) -> Option<Release> {
        let (version, url) = (self.latest.as_ref()?, self.url.as_ref()?);
        let hidden = self.later.as_deref().is_some_and(|l| !is_newer(version, l));
        (is_newer(version, VERSION) && !hidden).then(|| Release {
            version: version.clone(),
            url: url.clone(),
        })
    }
}

// ------------------------------------------------------------------------------------------ the desktop

/// Shows `file` in the file manager: the folder with the file selected where that is cheap (Windows
/// `explorer /select,`, macOS `open -R`), else the folder (`xdg-open`).
#[cfg_attr(test, allow(dead_code))] // the UI tests record instead of starting programs
pub fn reveal(file: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    let mut cmd = {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new("explorer");
        // explorer reads `/select,"path"` itself: the quotes must not wrap the switch (Rust's quoting would).
        c.raw_arg(format!("/select,\"{}\"", file.display()));
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = Command::new("open");
        c.arg("-R").arg(file);
        c
    };
    #[cfg(not(any(windows, target_os = "macos")))]
    let mut cmd = {
        let mut c = Command::new("xdg-open");
        c.arg(file.parent().unwrap_or(Path::new(".")));
        c
    };
    spawn_detached(&mut cmd)
}

/// Opens `url` in the browser (`url` is percent-encoded: no spaces, quotes or commas for the shell to split).
#[cfg_attr(test, allow(dead_code))] // the UI tests record instead of starting programs
pub fn open_url(url: &str) -> std::io::Result<()> {
    // The browser version: a new tab.
    #[cfg(target_arch = "wasm32")]
    {
        web_sys::window()
            .and_then(|w| w.open_with_url_and_target(url, "_blank").ok())
            .map(drop)
            .ok_or_else(|| std::io::Error::other("de browser weigerde een nieuw tabblad"))
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let program = if cfg!(windows) {
            "explorer"
        } else if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        spawn_detached(Command::new(program).arg(url))
    }
}

/// Starts `cmd` and reaps it on a thread (xdg-open returns at once; explorer when its window is up).
// The UI tests record instead of starting programs; the browser version starts none.
#[cfg_attr(any(test, target_arch = "wasm32"), allow(dead_code))]
fn spawn_detached(cmd: &mut Command) -> std::io::Result<()> {
    let mut child = cmd.stdin(std::process::Stdio::null()).spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// Where "Probleem melden…" saves the report: `Documenten/Maatwerk` (where packages are unpacked), made if
/// needed.
pub fn report_dir() -> PathBuf {
    crate::ui::controller::default_unpack_parent()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_as_numbers() {
        assert_eq!(parse_version("v0.10.2"), Some((0, 10, 2)));
        assert_eq!(parse_version("1.2"), Some((1, 2, 0)));
        assert_eq!(parse_version("V2"), Some((2, 0, 0)));
        assert_eq!(parse_version("v1.0.0-rc1"), Some((1, 0, 0)));
        assert_eq!(parse_version("1.2.3.4"), None);
        assert_eq!(parse_version("nieuw"), None);
        assert!(is_newer("v0.10.0", "0.9.9"));
        assert!(is_newer("1.0.0", "0.99.0"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.0.9", "0.1.0"));
        assert!(!is_newer("onzin", "0.1.0"));
    }

    #[test]
    fn the_release_comes_from_tag_name_and_html_url() {
        let json = r#"{"tag_name":"v0.7.0","name":"Maatwerk 0.7","html_url":"https://github.com/o/m/releases/tag/v0.7.0",
                       "assets":[]}"#;
        assert_eq!(
            parse_release(json),
            Some(Release {
                version: "0.7.0".into(),
                url: "https://github.com/o/m/releases/tag/v0.7.0".into()
            })
        );
        assert_eq!(parse_release(r#"{"message":"Not Found"}"#), None);
        assert_eq!(
            parse_release(r#"{"tag_name":"latest","html_url":"https://github.com/x"}"#),
            None
        );
        assert_eq!(
            parse_release(r#"{"tag_name":"v1.0.0","html_url":"https://elders.example/x"}"#),
            None,
            "only a github.com link opens"
        );
        assert_eq!(parse_release("geen json"), None);
    }

    #[test]
    fn a_repo_is_owner_slash_name() {
        assert_eq!(valid_repo(" o-1/maat.werk "), Some("o-1/maat.werk".into()));
        for bad in ["", "maatwerk", "/m", "o/", "o/m/x", "o m/x", "o/m?x"] {
            assert_eq!(valid_repo(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_issue_link_is_encoded_and_short() {
        let url = issue_url("voorbeeld/maatwerk", "maatwerk-diagnose-20261208-1403.txt");
        assert!(
            url.starts_with("https://github.com/voorbeeld/maatwerk/issues/new?title=Probleem%3A%20&body=")
        );
        let body = url.split("&body=").nth(1).unwrap();
        assert!(
            !body.contains([' ', '\n', '&', '?', ',', '"', '#']),
            "only unreserved characters and %XX: {body}"
        );
        assert!(body.contains("Wat%20deed%20je%3F") && body.contains("Wat%20gebeurde%20er%3F"));
        assert!(body.contains(&format!("Maatwerk%20{VERSION}")));
        assert!(body.contains("Sleep%20het%20rapport%20%28maatwerk-diagnose-20261208-1403.txt%29"));
        assert!(url.len() < 600, "{}", url.len());
        assert_eq!(encode("é/ "), "%C3%A9%2F%20");
    }

    #[test]
    fn the_check_is_due_once_a_day_and_later_hides_one_version() {
        let now = 1_800_000_000;
        let mut s = UpdateState::default();
        assert!(s.due(now));
        s.checked = Some(crate::sessie::rfc3339_utc(now - 3600));
        assert!(!s.due(now));
        assert!(s.due(now + CHECK_EVERY_S));
        assert!(s.due(now - 7200), "a clock that went back");
        assert_eq!(s.offer(), None);
        s.latest = Some("999.0.0".into());
        s.url = Some("https://github.com/o/m/releases/tag/v999.0.0".into());
        assert_eq!(s.offer().map(|r| r.version), Some("999.0.0".into()));
        s.later = Some("999.0.0".into());
        assert_eq!(s.offer(), None, "Later");
        s.latest = Some("999.0.1".into());
        assert!(s.offer().is_some(), "a newer one shows again");
        s.latest = Some(VERSION.into());
        s.later = None;
        assert_eq!(s.offer(), None, "this version");
    }

    /// curl as a shell script: its arguments, its answer; a failing one is an error.
    #[cfg(unix)]
    #[test]
    fn fetch_runs_curl_on_the_releases_api() {
        let dir = crate::ui::test_support::temp_dir("curl");
        let curl = dir.path().join("curl");
        let args = dir.path().join("args");
        crate::ui::test_support::script(
            &curl,
            &format!(
                "printf '%s\\n' \"$@\" > '{}'\necho '{{\"tag_name\":\"v3.1.4\",\"html_url\":\"https://github.com/o/m/releases/tag/v3.1.4\"}}'",
                args.display()
            ),
        );
        let r = fetch_latest(&curl, "o/m").unwrap();
        assert_eq!(r.version, "3.1.4");
        assert_eq!(
            std::fs::read_to_string(&args).unwrap(),
            "-fsSL\n--max-time\n5\n-H\nAccept: application/vnd.github+json\n\
             https://api.github.com/repos/o/m/releases/latest\n"
        );
        crate::ui::test_support::script(&curl, "echo 'curl: (22) 404' >&2\nexit 22");
        let e = fetch_latest(&curl, "o/m").unwrap_err().to_string();
        assert!(e.contains("404"), "{e}");
        assert!(fetch_latest(&dir.path().join("geen-curl"), "o/m").is_err());
    }
}
