# CLI Workflow

## 固定工作区

所有命令在当前项目执行：

```bash
cd /home/tiger/Documents/agents/stock-select
git status --short --branch
```

配置优先级是 CLI 参数 > shell 环境变量 > 当前目录 `.env`。常用变量：

- `STOCK_SELECT_RUNTIME_ROOT`
- `DUCKDB_PATH`
- `QUACK_AUTH_TOKEN`（Quack 服务必需）
- `QUACK_SSL_FINGERPRINT`（TLS 指纹，可选）
- `TUSHARE_TOKEN`

不要打印凭据值。缺少 runtime 时优先使用 `.env` 的 `STOCK_SELECT_RUNTIME_ROOT`；仍缺省时 CLI 默认 `~/.agents/skills/stock-select/runtime`。

`DUCKDB_PATH` 可设为本地 DuckDB 文件路径或 `quack://host:port`。prepared 中间缓存使用 Parquet（schema 21）；旧二进制缓存不会加载。screen 方法为 `b2`、`scm`、`pbm`，可按 method 分别运行和比较。检查市场状态与情绪周期时运行 `stock-select-rs market-regime --start-date <YYYY-MM-DD> --end-date <YYYY-MM-DD>`。

## 盘后筛选排序

```bash
stock-select-rs run \
  --method b2 \
  --pick-date <YYYY-MM-DD>
```

只读查看榜单：

```bash
stock-select-rs show \
  --method b2 \
  --pick-date <YYYY-MM-DD> \
  --limit 20
```

输出位于 `select/<YYYY-MM-DD>.<method>/`，包含 `run.json`（整批 `run_id` 清单，末步原子发布）、精简 `candidates.json`、`ranked.json`、`display.json` 与可选 `feature_vectors.json`；因子统一写入 `factors/<YYYY-MM-DD>.<method>/` 并通过 `run.json.factors_source` 关联当次 `run_id` 隔离快照。

`show` 为纯只读命令，若目标日期产物不存在会报错并提示先运行 `stock-select-rs run`。`--format table` 在顶部显示市场环境、情绪周期和开仓门控摘要，列 5 为 `开仓 / 原分` 或 `原分 / 归一`；脚本消费 `--format tsv` 时保持严格 5 列。

## 盘中筛选排序

```bash
stock-select-rs run \
  --method b2 \
  --intraday
```

需要指定日期时：

```bash
stock-select-rs run \
  --method b2 \
  --intraday \
  --pick-date <YYYY-MM-DD>
```

盘中 artifact key 是 `<YYYY-MM-DD>.intraday.<method>`，且 `display.json` 每行会绑定本次选股实际使用的实时行情 `today_bar`（`price_basis = "raw_live_asof_pick_date"`）。查看盘中榜单同样带 `--intraday`：

```bash
stock-select-rs show --method b2 --intraday --limit 20
```

盘中不临时计算市场环境。没有上一交易日环境时，手动给环境：

```bash
stock-select-rs run \
  --method b2 \
  --intraday \
  --environment-state neutral \
  --environment-reason "manual intraday context"
```

清理盘中临时产物（不触及 `models/` 与 EOD 产物）：

```bash
stock-select-rs clean-intraday --dry-run
stock-select-rs clean-intraday
```
