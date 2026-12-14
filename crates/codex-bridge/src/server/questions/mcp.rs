use super::*;

// MCP 表单和普通提问使用不同的响应结构。保留原始字段名，只发送用户明确填写的值。
#[derive(Debug)]
pub struct McpPrompt {
    fields: Vec<(String, Value, bool)>,
    url: Option<String>,
    unsupported: bool,
}

impl Waiting {
    pub(super) fn elicitation(
        message: &Value,
        thread: &str,
        turn: &str,
    ) -> Option<(Self, PlanQuestion)> {
        let p = &message["params"];
        let id = &message["id"];
        if p["threadId"] != thread
            || (!p["turnId"].is_null() && p["turnId"] != turn)
            || !(id.is_i64() || id.as_str().is_some_and(|s| !s.is_empty()))
        {
            return None;
        }
        let server = p["serverName"].as_str()?.trim();
        if server.is_empty() {
            return None;
        }
        let mut prompt = McpPrompt {
            fields: vec![],
            url: None,
            unsupported: false,
        };
        let mut questions = vec![];
        let text = p["message"].as_str().unwrap_or_default().trim();
        let summary = format!("MCP · {server}\n{text}");
        let mut approval = None;
        match p["mode"].as_str() {
            Some("url") if !text.is_empty() => {
                if let Some(url) = p["url"]
                    .as_str()
                    .and_then(|s| Url::parse(s).ok())
                    .filter(|u| {
                        u.scheme() == "https"
                            && u.host_str().is_some()
                            && u.username().is_empty()
                            && u.password().is_none()
                    })
                {
                    approval = Some(format!("{summary}\n{url}"));
                    prompt.url = Some(url.to_string());
                } else {
                    prompt.unsupported = true;
                }
            }
            Some("form" | "openai/form" | "openaiForm") if !text.is_empty() => {
                let schema = &p["requestedSchema"];
                if let Some(fields) = schema["properties"]
                    .as_object()
                    .filter(|v| v.len() <= 32 && schema["type"] == "object")
                {
                    let required = schema["required"].as_array().cloned().unwrap_or_default();
                    prompt.unsupported = required
                        .iter()
                        .any(|key| !key.as_str().is_some_and(|k| fields.contains_key(k)));
                    for (key, spec) in fields {
                        let needed = required.iter().any(|k| k == key);
                        let Some(kind) = spec["type"].as_str().filter(|k| {
                            matches!(*k, "string" | "boolean" | "integer" | "number" | "array")
                        }) else {
                            prompt.unsupported = true;
                            break;
                        };
                        if spec["format"] == "password"
                            || spec["writeOnly"] == true
                            || spec["isSecret"] == true
                            || key.trim().is_empty()
                        {
                            prompt.unsupported = true;
                            break;
                        }
                        let options = choices(spec);
                        if kind == "array" && options.is_empty() {
                            prompt.unsupported = true;
                            break;
                        }
                        let title = spec["title"].as_str().unwrap_or(key);
                        let description = spec["description"].as_str().unwrap_or_default();
                        let hint = if needed { "required" } else { "optional" };
                        questions.push(json!({"id":key,"header":"MCP","question":format!("{summary}\n{title} ({kind}, {hint}) {description}"),
                            "options":options,"multiSelect":kind=="array"}));
                        prompt.fields.push((key.clone(), spec.clone(), needed));
                    }
                    if fields.is_empty() {
                        approval = Some(summary);
                    }
                } else {
                    prompt.unsupported = true;
                }
            }
            _ => prompt.unsupported = true,
        }
        if prompt.unsupported {
            questions.clear();
            approval = Some(format!(
                "MCP · {server}\nThis request requires an unsupported form, link or device verification. No data will be sent."
            ));
        }
        let (reply, receiver) = oneshot::channel();
        Some((
            Self {
                mcp: true,
                approval: false,
                id: id.clone(),
                receiver,
            },
            PlanQuestion {
                mcp: Some(prompt),
                questions,
                approval,
                reply,
            },
        ))
    }
}

fn choices(spec: &Value) -> Vec<Value> {
    if spec["type"] == "boolean" {
        return vec![json!({"label":"true"}), json!({"label":"false"})];
    }
    let s = if spec["type"] == "array" {
        &spec["items"]
    } else {
        spec
    };
    ["enum", "oneOf", "anyOf"]
        .iter()
        .find_map(|k| s[*k].as_array())
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(i, v)| {
            let value = v.as_str().or_else(|| v["const"].as_str())?;
            let label = v["title"]
                .as_str()
                .or_else(|| s["enumNames"][i].as_str())
                .unwrap_or(value);
            Some(json!({"label":label,"value":value}))
        })
        .collect()
}

impl McpPrompt {
    pub fn url(&self) -> Option<&str> {
        self.url.as_deref()
    }
    pub fn unsupported(&self) -> bool {
        self.unsupported
    }
    pub fn answer(&self, answer: &Value) -> std::result::Result<Value, String> {
        let accept = if self.fields.is_empty() {
            answer["optionId"] == "allowOnce"
        } else {
            answer["action"] == "accept"
        };
        if !accept || self.unsupported {
            return Ok(json!({"action":"decline","content":null,"_meta":null}));
        }
        let mut data = json!({});
        for (i, (key, spec, needed)) in self.fields.iter().enumerate() {
            let v = &answer["content"][format!("answer_{i}")];
            if v.is_null() && !needed {
                continue;
            }
            let invalid = || {
                format!(
                    "Enter a valid {} for {key}.",
                    spec["type"].as_str().unwrap_or("value")
                )
            };
            let options = choices(spec);
            let allowed = |v: &Value| {
                options.is_empty()
                    || options
                        .iter()
                        .any(|o| o["value"] == *v || (o["value"].is_null() && o["label"] == *v))
            };
            let bounds = |n: f64, lo: &str, hi: &str| {
                spec[lo].as_f64().is_none_or(|m| n >= m) && spec[hi].as_f64().is_none_or(|m| n <= m)
            };
            data[key] = match spec["type"].as_str() {
                Some("boolean") => json!(
                    v.as_str()
                        .and_then(|s| s.parse::<bool>().ok())
                        .ok_or_else(invalid)?
                ),
                Some("integer" | "number") => {
                    let n = v
                        .as_str()
                        .and_then(|s| s.parse::<serde_json::Number>().ok())
                        .ok_or_else(invalid)?;
                    if (spec["type"] == "integer" && !n.is_i64() && !n.is_u64())
                        || !n.as_f64().is_some_and(|n| bounds(n, "minimum", "maximum"))
                    {
                        return Err(invalid());
                    }
                    Value::Number(n)
                }
                Some("string")
                    if allowed(v)
                        && v.as_str().is_some_and(|s| {
                            !s.trim().is_empty()
                                && bounds(s.chars().count() as f64, "minLength", "maxLength")
                        }) =>
                {
                    v.clone()
                }
                Some("array")
                    if v.as_array().is_some_and(|a| {
                        !a.is_empty()
                            && a.iter().all(allowed)
                            && bounds(a.len() as f64, "minItems", "maxItems")
                    }) =>
                {
                    v.clone()
                }
                _ => return Err(invalid()),
            };
        }
        Ok(
            json!({"action":"accept","content":if self.url.is_some(){Value::Null}else{data},"_meta":null}),
        )
    }
}
