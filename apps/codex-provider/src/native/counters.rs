//! Codex reports thread lifetime counters. Only a delta belongs to this run.
//! Compaction and resume can repeat the last request without changing the counters.
use super::{Value, event, json};

const KEYS: [&str; 6] = [
    "inputTokens",
    "outputTokens",
    "totalTokens",
    "cachedInputTokens",
    "cacheWriteInputTokens",
    "reasoningOutputTokens",
];

type Counts = [Option<u64>; KEYS.len()];

fn read(value: &Value) -> Counts {
    KEYS.map(|k| value[k].as_u64().filter(|v| *v <= 9_007_199_254_740_991))
}

fn metrics(values: Counts) -> Value {
    Value::Object(
        KEYS.into_iter()
            .zip(values)
            .filter_map(|(key, n)| Some((key.into(), json!(n?))))
            .collect(),
    )
}

pub(in crate::native) struct Counters {
    previous: Option<Counts>,
    subtotal: Option<Counts>,
    partial: bool,
    model: String,
    requests: usize,
}

impl Counters {
    pub(in crate::native) fn new(resumed: bool, model: &str) -> Self {
        Self {
            previous: (!resumed).then_some([Some(0); KEYS.len()]),
            subtotal: None,
            partial: false,
            model: model.to_owned(),
            requests: 0,
        }
    }

    pub(in crate::native) fn resume(&mut self, total: &Value) {
        if self.previous.is_none() && self.subtotal.is_none() && total["totalTokens"].is_u64() {
            self.previous = Some(read(total));
        }
    }

    pub(in crate::native) fn reroute(&mut self, model: &str) {
        self.model = model.to_owned();
    }

    pub(in crate::native) fn update(&mut self, usage: &Value) -> Option<Value> {
        let total = read(&usage["total"]);
        let last = read(&usage["last"]);
        let current = total[2]?;
        let delta = if let Some(prev) = self.previous {
            if current == prev[2]? {
                return None;
            }
            if current < prev[2]? {
                // A reset or a delayed older notification cannot establish a new baseline.
                self.partial = true;
                return self.snapshot(None);
            }
            let diff: Counts = std::array::from_fn(|i| total[i]?.checked_sub(prev[i]?));
            if diff[0].is_none() || diff[1].is_none() {
                self.partial = true;
            }
            diff
        } else {
            // A resumed CLI may omit its initial snapshot. Never charge the thread total.
            self.partial = true;
            if last[2]? > current {
                return None;
            }
            last
        };
        self.previous = Some(total);
        self.subtotal = Some(match self.subtotal {
            Some(old) => std::array::from_fn(|i| old[i]?.checked_add(delta[i]?)),
            None => delta,
        });
        let request = if delta[2] == last[2]
            && delta[2] != Some(0)
            && (0..2).all(|i| delta[i].is_none() || last[i] == delta[i])
        {
            self.requests += 1;
            let mut item = metrics(last);
            item["model"] = json!(self.model);
            item["index"] = json!(self.requests);
            Some(item)
        } else {
            None
        };
        self.snapshot(request)
    }

    fn snapshot(&self, request: Option<Value>) -> Option<Value> {
        let mut usage = metrics(self.subtotal?);
        usage["scope"] = json!("thread");
        if self.partial {
            usage["partial"] = json!(true);
        }
        if request.is_some() {
            usage["requestCount"] = json!(self.requests);
        }
        Some(event(
            "usage.updated",
            json!({"usage":usage,"request":request,"requestsIncomplete":request.is_none() || self.partial}),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(n: u64) -> Value {
        json!({"inputTokens":n*10,"outputTokens":n,"totalTokens":n*11,
            "cachedInputTokens":n*8,"reasoningOutputTokens":n})
    }
    #[test]
    fn only_deltas_and_identifiable_requests_survive() {
        let mut counts = Counters::new(true, "first");
        counts.resume(&sample(50));
        let update = |n| json!({"last":sample(1),"total":sample(n)});
        let first = counts.update(&update(51)).unwrap();
        assert_eq!(first["data"]["usage"]["totalTokens"], 11);
        assert!(counts.update(&update(51)).is_none());
        counts.reroute("next");
        let second = counts.update(&update(52)).unwrap();
        assert_eq!(second["data"]["request"]["model"], "next");
        assert_eq!(second["data"]["usage"]["cachedInputTokens"], 16);
        let gap = counts.update(&update(54)).unwrap();
        assert!(gap["data"]["request"].is_null());
        assert_eq!(gap["data"]["requestsIncomplete"], true);
        let reset = counts.update(&update(2)).unwrap();
        assert_eq!(reset["data"]["usage"]["partial"], true);
        assert_eq!(reset["data"]["usage"]["totalTokens"], 44);
    }
    #[test]
    fn missing_resume_baseline_is_partial() {
        let mut counts = Counters::new(true, "gpt");
        let row = counts
            .update(&json!({"total":sample(300),"last":sample(1)}))
            .unwrap();
        assert_eq!(row["data"]["usage"]["partial"], true);
        assert_eq!(row["data"]["usage"]["totalTokens"], 11);
    }
}
