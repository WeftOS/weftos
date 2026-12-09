//! Instant queries against a local Prometheus (`GET /api/v1/query`).

use std::collections::BTreeMap;
use std::future::Future;
use std::time::Duration;

use serde_json::Value;

/// Longest Prometheus answer read.
const MAX_ANSWER: usize = 4 * 1024 * 1024;

/// One element of an instant vector, as Prometheus answered it.
#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    /// Series labels, `__name__` included when Prometheus sent it.
    pub labels: BTreeMap<String, String>,
    /// Sample (evaluation) time, Unix seconds.
    pub t: f64,
    /// The value; `NaN` and `±Inf` are kept as Prometheus sent them.
    pub v: f64,
}

/// Where instant vectors come from: [`Http`] in production, a table in tests.
pub trait Source {
    /// Runs one instant query.
    ///
    /// # Errors
    ///
    /// A short, secret-free reason: transport failure, timeout, non-success
    /// status, or a result that is not a vector.
    fn query(&self, promql: &str) -> impl Future<Output = Result<Vec<Sample>, String>> + Send;
}

/// Prometheus over HTTP.
#[derive(Debug, Clone)]
pub struct Http {
    base: String,
    client: reqwest::Client,
}

impl Http {
    /// A client for `base` (such as `http://127.0.0.1:9090`) with a per-query timeout.
    ///
    /// # Errors
    ///
    /// When the HTTP client cannot be built.
    pub fn new(base: &str, timeout: Duration) -> Result<Self, String> {
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .no_proxy()
            .build()
            .map_err(|e| format!("prometheus client: {e}"))?;
        Ok(Self {
            base: base.trim_end_matches('/').to_owned(),
            client,
        })
    }

    /// The base URL.
    #[must_use]
    pub fn base(&self) -> &str {
        &self.base
    }
}

impl Source for Http {
    async fn query(&self, promql: &str) -> Result<Vec<Sample>, String> {
        let resp = self
            .client
            .get(format!("{}/api/v1/query", self.base))
            .query(&[("query", promql)])
            .send()
            .await
            .map_err(|e| format!("prometheus unreachable: {}", e.without_url()))?;
        let status = resp.status().as_u16();
        let body = resp
            .bytes()
            .await
            .map_err(|e| format!("prometheus read: {}", e.without_url()))?;
        if body.len() > MAX_ANSWER {
            return Err(format!("prometheus answer over {MAX_ANSWER} bytes"));
        }
        if !(200..300).contains(&status) {
            return Err(format!("prometheus HTTP {status}"));
        }
        parse_vector(&body)
    }
}

/// Parses a `/api/v1/query` answer whose result is an instant vector.
///
/// # Errors
///
/// When the JSON is not a successful vector answer.
pub fn parse_vector(body: &[u8]) -> Result<Vec<Sample>, String> {
    let v: Value = serde_json::from_slice(body).map_err(|e| format!("prometheus JSON: {e}"))?;
    if v.get("status").and_then(Value::as_str) != Some("success") {
        let err = v
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("no error text");
        return Err(format!("prometheus error: {err}"));
    }
    let data = v.get("data").ok_or("prometheus answer has no data")?;
    if data.get("resultType").and_then(Value::as_str) != Some("vector") {
        return Err("prometheus result is not a vector".into());
    }
    let items = data
        .get("result")
        .and_then(Value::as_array)
        .ok_or("prometheus vector has no result")?;
    Ok(items.iter().filter_map(sample).collect())
}

fn sample(item: &Value) -> Option<Sample> {
    let labels = item
        .get("metric")?
        .as_object()?
        .iter()
        .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned())))
        .collect();
    let pair = item.get("value")?.as_array()?;
    let t = pair.first()?.as_f64()?;
    let v = pair.get(1)?.as_str()?.parse::<f64>().ok()?;
    Some(Sample { labels, t, v })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_instant_vector_with_sample_time() {
        let body = br#"{"status":"success","data":{"resultType":"vector","result":[
            {"metric":{"__name__":"hl_power_watts","bus_id":"0000:cd:00.0"},"value":[1795644714.87,"63"]},
            {"metric":{"bus_id":"x"},"value":[1.5,"NaN"]}]}}"#;
        let v = parse_vector(body).expect("vector");
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].labels["bus_id"], "0000:cd:00.0");
        assert!((v[0].t - 1_795_644_714.87).abs() < 1e-6);
        assert!((v[0].v - 63.0).abs() < f64::EPSILON);
        assert!(v[1].v.is_nan());
    }

    #[test]
    fn errors_are_reported() {
        let e = parse_vector(br#"{"status":"error","error":"bad_data: parse error"}"#)
            .expect_err("error");
        assert!(e.contains("parse error"), "{e}");
        let e = parse_vector(br#"{"status":"success","data":{"resultType":"matrix","result":[]}}"#)
            .expect_err("matrix");
        assert!(e.contains("not a vector"), "{e}");
    }
}
