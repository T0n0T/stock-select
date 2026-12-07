---
name: stock-select
description: Use when operating the local stock-select Rust CLI workspace for A-share screening, EOD or intraday ranking runs, read-only show inspection, market-regime checks, or intraday artifact cleanup.
---

# Stock Select CLI

本 skill 只服务当前工作区：

```text
/home/tiger/Documents/agents/stock-select
```

二进制是 `stock-select-rs`。开始操作前进入该目录，先运行 `git status --short --branch`，并把现有未提交改动视为用户改动。CLI、训练脚本和维护脚本默认读取当前目录 `.env`；不要打印 `.env` 中的数据库路径、`DUCKDB_PATH` 或 token 的具体值。

数据从 `DUCKDB_PATH` 指向的本地 DuckDB 文件或 Quack 服务读取；Quack 凭据使用 `QUACK_AUTH_TOKEN` 和可选的 `QUACK_SSL_FINGERPRINT`。`screen` 支持 `b2`、`scm`、`pbm`，可按 `--method` 分别运行和比较多方法结果，prepared 中间缓存为 Parquet（schema 21）。`stock-select-rs market-regime --start-date <YYYY-MM-DD> --end-date <YYYY-MM-DD>` 用于检查市场环境分数与情绪周期。

## 何时使用

- 用户要用 CLI 做某个交易日的盘后筛选排序、盘中筛选排序、只读查看榜单或清理盘中缓存。
- 用户要让智能体理解 `runtime/` 目录结构与只读选股产物契约（`schema_version = 2`、整批 `run_id` 清单、`factors_source` 快照隔离与盘中 `today_bar`）。
- 视觉 K 线画图、多模态子代理复盘与 HTML 报告已从 `stock-select` 退役，移交独立只读下游复盘工作台（`stock-review`）承接。

## 快速流程

盘后 EOD：

```bash
stock-select-rs run --method b2 --pick-date <YYYY-MM-DD>
stock-select-rs show --method b2 --pick-date <YYYY-MM-DD> --limit 20
```

盘中 intraday：

```bash
stock-select-rs run --method b2 --intraday
stock-select-rs show --method b2 --intraday --limit 20
```

盘中 artifact key 是 `<date>.intraday.<method>`；盘中查询 `show` 也要带 `--intraday`。盘中没有可用上一交易日环境时，补 `--environment-state weak|neutral|strong --environment-reason "<reason>"`。

`show` 为纯只读榜单查看器（不触发筛选、推理或写 `record.csv`；产物缺失时明确提示先执行 `stock-select-rs run`）。`show --format table` 在表格前显示市场状态、情绪周期和开仓门控摘要，列 5 根据策略显示 `开仓 / 原分` 或 `原分 / 归一`。脚本消费请使用 `--format tsv`，其输出严格为 5 列（`排名 | 代码 | 名称 | 行业 | 开仓 / 原分`）。

## References

- `references/cli-workflow.md`：EOD、盘中、`screen`、`run`、`show`、`clean-intraday` 的 CLI 命令。
- `references/runtime-layout.md`：`runtime` 目录结构、只读产物契约 v2 与 artifact key 规则。
