use super::*;

impl<R: AsyncRead + Unpin, W: AsyncWrite + Unpin> Connection<R, W> {
    pub(super) async fn send(&mut self, message: &Value) -> Result<()> {
        let mut bytes = serde_json::to_vec(message)?;
        bytes.push(b'\n');
        self.input.write_all(&bytes).await?;
        self.input.flush().await
    }

    // Stop can win a select after a partial read. Retain the prefix for the next poll.
    pub(super) async fn read_message(&mut self, buf: &mut Vec<u8>) -> Result<Value> {
        (&mut self.output)
            .take(MAX_REPLY - buf.len() as u64)
            .read_until(b'\n', buf)
            .await?;
        if buf.last() != Some(&b'\n') {
            return Err(Error::other("Incomplete or oversized server response"));
        }
        let message = serde_json::from_slice(buf).map_err(|_| Error::other("Invalid server JSON"));
        buf.clear();
        message
    }

    // Reject server requests even when their ID overlaps a client request.
    pub(super) async fn reject_request(&mut self, message: &Value) -> Result<bool> {
        if message.get("method").is_some()
            && let Some(id) = message.get("id")
        {
            self.send(
                &json!({"id":id,"error":{"code":-32601,"message":"Unsupported server request"}}),
            )
            .await?;
            return Ok(true);
        }
        Ok(false)
    }

    pub(super) async fn receive(&mut self) -> Result<Value> {
        let mut buf = Vec::new();
        loop {
            let message = self.read_message(&mut buf).await?;
            if self.reject_request(&message).await? {
                continue;
            }
            return Ok(message);
        }
    }

    pub(super) async fn rpc(&mut self, request: Value) -> Result<Value> {
        self.rpc_with_events(request, |_| Ok(())).await
    }

    pub(super) async fn rpc_with_events(
        &mut self,
        request: Value,
        mut on_event: impl FnMut(Value) -> Result<()>,
    ) -> Result<Value> {
        if std::mem::replace(&mut self.poisoned, true) {
            return Err(Error::other("Reconnect after interrupted request"));
        }
        let reply = timeout(RPC_TIMEOUT, async {
            self.send(&request).await?;
            loop {
                let message = self.receive().await?;
                if message.get("method").is_some() {
                    on_event(message)?;
                    continue;
                }
                if message["id"] != request["id"] {
                    return Err(Error::other("Unexpected response ID"));
                }
                if let Some(error) = message.get("error") {
                    // 匹配请求的完整 RPC 错误不会破坏流边界，额度查询失败后仍可读取模型。
                    if error["code"].is_i64()
                        && error["message"].is_string()
                        && message.get("result").is_none()
                    {
                        self.poisoned = false;
                    }
                    return Err(Error::other(format!(
                        "{} failed (code {})",
                        request["method"],
                        error["code"].as_i64().unwrap_or(-1)
                    )));
                }
                return message
                    .get("result")
                    .cloned()
                    .ok_or_else(|| Error::other("Missing RPC result"));
            }
        })
        .await
        .map_err(|_| Error::other("Server response timed out"))??;
        self.poisoned = false;
        Ok(reply)
    }
}
