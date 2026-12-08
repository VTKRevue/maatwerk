//! Parsers for the `/proc` files the sampler and the report read (Linux `proc(5)` formats). Pure functions on
//! the file text, so tests can feed fixtures.

/// Clock ticks per second of `utime`/`stime` (`USER_HZ`): fixed at 100 by the Linux user ABI.
pub const CLK_TCK: f64 = 100.0;

/// The fields of `/proc/<pid>/stat` (or `/proc/<pid>/task/<tid>/stat`) that the sampler uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stat<'a> {
    /// `comm`: the thread or process name (at most 15 bytes).
    pub comm: &'a str,
    pub ppid: u32,
    /// User and system time, in clock ticks.
    pub utime: u64,
    pub stime: u64,
    /// User and system time of waited-for (exited) children, in clock ticks.
    pub cutime: u64,
    pub cstime: u64,
}

impl Stat<'_> {
    /// `utime + stime`.
    pub fn ticks(&self) -> u64 {
        self.utime + self.stime
    }
}

/// Parses a `stat` line: `pid (comm) state ppid … utime stime cutime cstime …`. `comm` may contain spaces and
/// parentheses, so it runs to the **last** `)`.
pub fn parse_stat(s: &str) -> Option<Stat<'_>> {
    let open = s.find('(')?;
    let close = s.rfind(')')?;
    let comm = s.get(open + 1..close)?;
    // Fields after the comm, counted from `state` (field 3 in proc(5)) = index 0.
    let mut f = s.get(close + 1..)?.split_ascii_whitespace();
    let _state = f.next()?;
    let ppid = f.next()?.parse().ok()?;
    let mut f = f.skip(9); // pgrp session tty_nr tpgid flags minflt cminflt majflt cmajflt
    let mut num = || -> Option<u64> { f.next()?.parse::<i64>().ok().map(|v| v.max(0) as u64) };
    Some(Stat {
        comm,
        ppid,
        utime: num()?,
        stime: num()?,
        cutime: num()?,
        cstime: num()?,
    })
}

/// `key:   N kB` → N.
fn kb_field(line: &str, key: &str) -> Option<u64> {
    line.strip_prefix(key)?
        .trim()
        .trim_end_matches("kB")
        .trim()
        .parse()
        .ok()
}

/// The values of two `key: N kB` lines (`/proc/<pid>/status`, `/proc/meminfo`).
fn two_kb_fields(s: &str, a: &str, b: &str) -> (Option<u64>, Option<u64>) {
    let (mut x, mut y) = (None, None);
    for line in s.lines() {
        x = x.or_else(|| kb_field(line, a));
        y = y.or_else(|| kb_field(line, b));
    }
    (x, y)
}

/// `(VmRSS, VmHWM)` in kB from `/proc/<pid>/status`.
pub fn parse_status_rss(s: &str) -> (Option<u64>, Option<u64>) {
    two_kb_fields(s, "VmRSS:", "VmHWM:")
}

/// The three load averages of `/proc/loadavg`.
pub fn parse_loadavg(s: &str) -> Option<[f32; 3]> {
    let mut f = s.split_ascii_whitespace().map(|x| x.parse::<f32>().ok());
    Some([f.next()??, f.next()??, f.next()??])
}

/// Process ids in a `children` file (`/proc/<pid>/task/<tid>/children`: space-separated).
pub fn parse_children(s: &str) -> impl Iterator<Item = u32> + '_ {
    s.split_ascii_whitespace().filter_map(|x| x.parse().ok())
}

/// What the report shows of `/proc/cpuinfo`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CpuInfo {
    pub model: String,
    /// Logical CPUs (`processor` entries).
    pub logical: usize,
    /// Physical cores (distinct `physical id`/`core id` pairs); `None` when the file does not say.
    pub cores: Option<usize>,
}

pub fn parse_cpuinfo(s: &str) -> CpuInfo {
    let mut info = CpuInfo::default();
    let mut pairs = std::collections::BTreeSet::new();
    let mut physical = None;
    for line in s.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let (k, v) = (k.trim(), v.trim());
        match k {
            "processor" => info.logical += 1,
            "model name" if info.model.is_empty() => info.model = v.to_owned(),
            "physical id" => physical = Some(v.to_owned()),
            "core id" => {
                pairs.insert((physical.clone().unwrap_or_default(), v.to_owned()));
            }
            _ => {}
        }
    }
    info.cores = (!pairs.is_empty()).then_some(pairs.len());
    info
}

/// `(MemTotal, MemAvailable)` in kB from `/proc/meminfo`.
pub fn parse_meminfo(s: &str) -> (Option<u64>, Option<u64>) {
    two_kb_fields(s, "MemTotal:", "MemAvailable:")
}

/// `PRETTY_NAME` of `/etc/os-release` (quotes removed), else `NAME VERSION`.
pub fn parse_os_release(s: &str) -> Option<String> {
    let get = |key: &str| {
        s.lines().find_map(|l| {
            let v = l.strip_prefix(key)?.strip_prefix('=')?;
            Some(v.trim().trim_matches('"').to_owned())
        })
    };
    get("PRETTY_NAME").or_else(|| Some(format!("{} {}", get("NAME")?, get("VERSION").unwrap_or_default())))
}
