use super::*;

pub(super) struct Stream<'a, F> {
    pub(super) thread: &'a str,
    pub(super) turn: &'a str,
    pub(super) emit: F,
    pub(super) asked: BTreeSet<String>,
    pub(super) streamed: BTreeSet<String>,
    pub(super) delegate: delegate::Delegate,
    pub(super) explorers: explorer::Calls,
    pub(super) files: BTreeMap<String, String>,
}

impl<F: FnMut(TextEvent)> Stream<'_, F> {
    pub(super) fn event(&mut self, event: &Value) -> Option<Result<()>> {
        let params = &event["params"];
        if params["threadId"] != self.thread {
            return None;
        }
        if event["method"] == "turn/completed" && params["turn"]["id"] == self.turn {
            return Some(match params["turn"]["status"].as_str() {
                Some("completed") => Ok(()),
                Some("interrupted") => {
                    (self.emit)(TextEvent::Stopped);
                    Ok(())
                }
                _ => Err(Error::other("Codex turn failed")),
            });
        }
        if params["turnId"] != self.turn {
            return None;
        }
        let method = event["method"].as_str()?;
        self.delegate.observe(method, &params["item"]);
        self.explorers.observe(method, &params["item"]);
        let item = &params["item"];
        if matches!(method, "item/started" | "item/completed") {
            for row in super::super::history::activity(item, method == "item/started", false) {
                (self.emit)(TextEvent::Command(row));
            }
        }
        if item["type"] == "commandExecution"
            && matches!(method, "item/started" | "item/completed")
            && let Some(row) = super::super::history::command(item, method == "item/started")
        {
            (self.emit)(TextEvent::Command(row));
        }
        if item["type"] == "fileChange"
            && let Some(id) = item["id"].as_str()
        {
            if method == "item/started"
                && let Some(changes) = item["changes"].as_array()
            {
                let paths = changes
                    .iter()
                    .filter_map(|v| v["path"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                if !paths.is_empty() {
                    self.files.insert(id.into(), paths);
                }
            } else if method == "item/completed" {
                self.files.remove(id);
            }
        }
        match method {
            "thread/tokenUsage/updated" => {
                // 累计用量包含多次请求，压缩后只有最近一次用量能反映当前上下文。
                let usage = &params["tokenUsage"];
                let used = usage["last"]["totalTokens"].as_u64()?;
                let limit = usage["modelContextWindow"].as_u64().filter(|n| *n > 0)?;
                let total = &usage["total"];
                let cache_counts = total["inputTokens"]
                    .as_u64()
                    .zip(total["cachedInputTokens"].as_u64())
                    .filter(|(input, cached)| *input > 0 && cached <= input);
                (self.emit)(TextEvent::ContextUsage {
                    used,
                    limit,
                    cache_counts,
                });
            }
            // 原生计划与普通回复可能交错，完成事件的全文必须独立保留。
            "item/plan/delta" => (self.emit)(TextEvent::Proposal {
                id: params["itemId"].as_str()?.into(),
                text: params["delta"].as_str()?.into(),
                complete: false,
            }),
            "item/completed" if item["type"] == "plan" => (self.emit)(TextEvent::Proposal {
                id: item["id"].as_str()?.into(),
                text: item["text"].as_str()?.into(),
                complete: true,
            }),
            "item/agentMessage/delta" => {
                let text = params["delta"].as_str().filter(|s| !s.is_empty())?;
                if self.streamed.insert(params["itemId"].as_str()?.to_owned())
                    && self.streamed.len() > 1
                {
                    (self.emit)(TextEvent::Boundary);
                }
                (self.emit)(TextEvent::Delta(text.into()));
            }
            "item/completed" if matches!(params["item"]["type"].as_str(), Some("agentMessage")) => {
                let item = &params["item"];
                let id = item["id"].as_str()?;
                // 异步提问通过完成事件携带选项，正文可能已流式输出，不能用正文去重来过滤问题。
                if item["delivery"] == "async"
                    && !id.trim().is_empty()
                    && let Ok(questions) = serde_json::from_value::<Vec<crate::AsyncQuestion>>(
                        item["questions"].clone(),
                    )
                    && !questions.is_empty()
                    && questions.iter().all(|q| {
                        !q.title.trim().is_empty()
                            && q.options.iter().flatten().all(|s| !s.trim().is_empty())
                    })
                    && self.asked.insert(id.to_owned())
                {
                    (self.emit)(TextEvent::AsyncQuestions {
                        id: id.into(),
                        questions,
                    });
                }
                // 无选项的紧急通知也需要提醒，不能降级为普通流式文本。
                if item["delivery"] == "async"
                    && !id.trim().is_empty()
                    && item["text"].as_str().is_some_and(|s| !s.trim().is_empty())
                    && self.asked.insert(id.to_owned())
                {
                    (self.emit)(TextEvent::Attention);
                }
                if self.streamed.insert(id.to_owned()) {
                    if self.streamed.len() > 1 {
                        (self.emit)(TextEvent::Boundary);
                    }
                    (self.emit)(TextEvent::Delta(item["text"].as_str()?.into()));
                }
            }
            "turn/plan/updated" => {
                let update = PlanUpdate::for_turn(event, self.thread, self.turn)?;
                (self.emit)(TextEvent::Plan(update.plan));
            }
            _ => {}
        }
        None
    }
}
