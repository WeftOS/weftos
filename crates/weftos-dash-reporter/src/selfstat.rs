//! The reporter's own footprint and pinning, from `/proc/self/status` (Linux).

use serde::Serialize;

/// What the reporter reports about itself.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SelfStat {
    /// Resident set size, KiB.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rss_kib: Option<u64>,
    /// CPUs this process may run on (`Cpus_allowed_list`), such as `32-59,96-123`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpus_allowed: Option<String>,
    /// NUMA nodes it may allocate from (`Mems_allowed_list`), such as `1`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mems_allowed: Option<String>,
}

impl SelfStat {
    /// Reads `/proc/self/status`; every field is `None` where it is not available.
    #[must_use]
    pub fn read() -> Self {
        std::fs::read_to_string("/proc/self/status")
            .map(|s| Self::parse(&s))
            .unwrap_or_default()
    }

    /// Parses the text of a `/proc/<pid>/status` file.
    #[must_use]
    pub fn parse(status: &str) -> Self {
        let field = |name: &str| {
            status.lines().find_map(|l| {
                l.strip_prefix(name)
                    .map(|v| v.trim_start_matches(':').trim().to_owned())
            })
        };
        Self {
            rss_kib: field("VmRSS").and_then(|v| v.trim_end_matches("kB").trim().parse().ok()),
            cpus_allowed: field("Cpus_allowed_list"),
            mems_allowed: field("Mems_allowed_list"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_status() {
        let s = SelfStat::parse(
            "Name:\tweft\nVmRSS:\t   9216 kB\nCpus_allowed_list:\t32-59,96-123\nMems_allowed_list:\t1\n",
        );
        assert_eq!(
            s,
            SelfStat {
                rss_kib: Some(9216),
                cpus_allowed: Some("32-59,96-123".into()),
                mems_allowed: Some("1".into())
            }
        );
    }
}
