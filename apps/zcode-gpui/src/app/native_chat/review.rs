use super::*;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct Review {
    pub supported: bool,
    pub required: bool,
    pub unresolved: bool,
    seen: BTreeSet<String>,
    next: u64,
    checks: BTreeMap<u64, String>,
    read: BTreeMap<String, String>,
    staged: BTreeMap<String, String>,
}

pub(super) fn spec() -> Value {
    json!({"type":"function","name":"TodoVerify","description":"Submit the final review after completing and checking the plan. Report completed with TodoWrite for every finished step, then call TodoRead. For each task with requiresReview=true, provide its exact id, a check number from availableChecks and a concrete observed result. Fix failed checks first. Review all original requirements. Never invent results.","inputSchema":{"type":"object","properties":{
        "review":{"type":"string","minLength":8,"maxLength":500},
        "items":{"type":"array","minItems":1,"maxItems":100,"items":{"type":"object","properties":{"id":{"type":"string"},"check":{"type":"integer","minimum":1},"result":{"type":"string","minLength":8,"maxLength":500}},"required":["id","check","result"],"additionalProperties":false}}
    },"required":["review","items"],"additionalProperties":false}})
}

impl Review {
    pub(super) fn observe(&mut self, key: String, kind: &str, ok: bool) {
        if !self.supported || !self.seen.insert(key) {
            return;
        }
        if kind == "fileChange" || !ok {
            self.required |= kind == "fileChange";
            self.checks.clear();
            self.staged.clear();
            return;
        }
        self.next += 1;
        self.checks.insert(self.next, kind.into());
        if self.checks.len() > 64 {
            self.checks.pop_first();
        }
    }

    pub(super) fn awaiting_review(&self) -> bool {
        self.required && self.staged.is_empty()
    }
    pub(super) fn plan(&mut self) {
        if self.supported {
            self.required = true;
            self.staged.clear();
        }
    }

    fn tasks(data: &Value) -> BTreeMap<String, String> {
        data["todos"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|t| t["requiresReview"] == true)
            .filter_map(|t| Some((t["id"].as_str()?.into(), t["content"].as_str()?.into())))
            .collect()
    }

    pub(super) fn describe(&mut self, mut data: Value) -> Value {
        let tasks = Self::tasks(&data);
        if tasks != self.read {
            self.staged.clear();
        }
        self.read = tasks;
        data["availableChecks"] = json!(
            self.checks
                .iter()
                .map(|(check, kind)| json!({"check":check,"kind":kind}))
                .collect::<Vec<_>>()
        );
        data["verificationRequired"] = json!(self.required);
        data
    }

    fn verify(&mut self, args: &Value, current: &Value) -> Result<Value, &'static str> {
        self.staged.clear();
        let valid = |v: &Value| {
            v.as_str()
                .is_some_and(|s| (8..=500).contains(&s.trim().chars().count()))
        };
        if !self.supported
            || !self.required
            || self.read.is_empty()
            || self.read != Self::tasks(current)
        {
            return Err("Read the current checklist with TodoRead before verifying open tasks.");
        }
        if current["todos"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|t| t["requiresReview"] == true && t["status"] != "needs_check")
        {
            return Err(
                "Work remains open. Finish the tasks and report completed with TodoWrite before final verification.",
            );
        }
        if !valid(&args["review"]) || args.as_object().is_none_or(|o| o.len() != 2) {
            return Err("Provide a concise final review of the original request.");
        }
        let items = args["items"]
            .as_array()
            .filter(|a| a.len() == self.read.len() && a.len() <= 100)
            .ok_or("Include every open agent task exactly once.")?;
        let mut staged = BTreeMap::new();
        for row in items {
            let id = row["id"]
                .as_str()
                .filter(|s| self.read.contains_key(*s))
                .ok_or("Unknown task ID. Call TodoRead.")?;
            let number = row["check"].as_u64().ok_or("Expected a check number.")?;
            let kind = self
                .checks
                .get(&number)
                .ok_or("Missing or stale check. Run a relevant check and call TodoRead.")?;
            if !valid(&row["result"])
                || row.as_object().is_none_or(|o| o.len() != 3)
                || staged.contains_key(id)
            {
                return Err("Supply one distinct item per task and describe its observed result.");
            }
            staged.insert(
                id.to_owned(),
                format!(
                    "{kind} #{number} · {}",
                    row["result"].as_str().unwrap().trim()
                ),
            );
        }
        self.staged = staged;
        Ok(json!({"reviewAccepted":true,"checkedTasks":self.staged.len()}))
    }
}

impl AppState {
    pub(crate) fn native_review_supported(&self, sid: &str) -> bool {
        self.native_threads
            .entries
            .get(sid)
            .is_some_and(|e| e.review.supported)
    }

    pub(super) fn submit_review(
        &mut self,
        ws: &str,
        sid: &str,
        args: &Value,
        cx: &mut Context<Self>,
    ) -> Result<Value, &'static str> {
        let current = self.desktop_todos(ws, sid, vec![], cx)?;
        self.native_threads
            .entries
            .get_mut(sid)
            .ok_or("Thread closed.")?
            .review
            .verify(args, &current)
    }

    pub(super) fn review_boundary(
        &mut self,
        sid: &str,
        call: godex_codex_bridge::DesktopCall,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.native_threads.entries.get(sid) else {
            return;
        };
        if !entry.review.required {
            // 排队的下一条输入属于新任务，不能引用前一轮的检查。
            self.native_threads.entries.get_mut(sid).unwrap().review = Review {
                supported: true,
                ..Default::default()
            };
            let _ = call.reply.send((true, String::new()));
            return;
        }
        let ws = entry.ws.clone();
        let current = self.desktop_todos(&ws, sid, vec![], cx);
        let review = &self.native_threads.entries[sid].review;
        let valid = current
            .as_ref()
            .is_ok_and(|data| Review::tasks(data) == review.read);
        let proof = review.staged.clone();
        let passed = valid && self.commit_review(&ws, sid, &proof, cx);
        let entry = self.native_threads.entries.get_mut(sid).unwrap();
        if passed {
            entry.review = Review {
                supported: true,
                ..Default::default()
            };
        } else if call.args["retry"] == true {
            entry.review.unresolved = true;
        }
        let _ = call.reply.send((passed, String::new()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_observed_successes_after_the_last_edit_can_verify() {
        let mut r = Review {
            supported: true,
            ..Default::default()
        };
        r.plan();
        let data = json!({"todos":[{"id":"a","content":"Check output","requiresReview":true,"status":"needs_check"}]});
        r.describe(data.clone());
        let args = json!({"review":"All requirements checked","items":[{"id":"a","check":1,"result":"Matched expected output"}]});
        assert!(r.verify(&args, &data).is_err());
        r.observe("first".into(), "commandExecution", true);
        let mut pending = data.clone();
        pending["todos"][0]["status"] = json!("pending");
        assert!(r.verify(&args, &pending).is_err());
        assert!(r.verify(&args, &data).is_ok());
        r.observe("edit".into(), "fileChange", true);
        assert!(r.staged.is_empty() && r.verify(&args, &data).is_err());
        r.observe("first".into(), "commandExecution", true);
        assert!(r.checks.is_empty());
        r.observe("new".into(), "commandExecution", true);
        r.observe("fail".into(), "commandExecution", false);
        assert!(r.checks.is_empty());
    }
}
