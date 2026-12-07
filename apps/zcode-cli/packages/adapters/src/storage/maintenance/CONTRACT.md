# cli-storage-maintenance

CLI 存储维护：保留期清理（删除空闲超过期限的任务树与 subagent 子树）、数据库压缩（原地 `VACUUM`）与 model-io 轨迹裁剪。入口是一次性进程 `storage-maintenance <stats|retention|compact>`，由 GPUI 触发。规格见 `docs/superpowers/specs/2026-12-07-storage-retention-and-compaction.md`。

不变量：

- 不在 Agent 后端进程里执行保留期清理或压缩：`node:sqlite` 同步执行，会卡住后端事件循环。
- 树的展开与 `listOwnedSessionTrees` 同一规则；树的活动时间取全树 `max(time_updated, 最新消息创建时间, time_deleted)`。
- 删除沿用永久删除记账：持租约清扫死进程驻留行并打开写入日志 → 一次引用扫描 → 每批准入事务里复核在用（存活进程的 `session_runtime_presence`、`admitted` 输入、`active` 目标、Host 排除）与截止时间，写 `session_purge`（deleting）→ 排空日志 → 保留列表 → 删文件 → 一个事务删行（含驻留行）并标记 deleted。写入日志只由持租约的运行开关，崩溃留下的在没有存活租约时清掉。中断留下的 deleting 凭据下次先补完。
- 被树外会话引用的附件文件保留（与永久删除一致）。
- 同一时间只有一个保留期清理在跑（`local_setting` 租约）；非强制运行在上次成功后的最小间隔内跳过。
- 压缩：其他存活进程登记了会话运行态、写锁 2 s 内拿不到时报告 `busy`；磁盘可用空间不足时报告 `insufficient-disk`，不开始。
- model-io：每个目录只保留最近 3 个会话文件，`model-io-no-session.jsonl` 不计数、不删除。
