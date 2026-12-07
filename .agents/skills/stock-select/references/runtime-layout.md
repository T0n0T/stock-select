# Runtime Layout

## Runtime Root

优先来自 `STOCK_SELECT_RUNTIME_ROOT`，缺省为：

```text
~/.agents/skills/stock-select/runtime
```

也可在命令中显式传 `--runtime-root <path>`。

## EOD Artifact

`stock-select-rs run --method b2 --pick-date 2026-06-05` 生成（产物信封 `schema_version = 2`，单日 `select/<key>.<method>/` 体积 `< 50 KB`）：

```text
<runtime>/
├── candidates/2026-06-05.b2.json
├── factors/2026-06-05.b2/
│   ├── factors.json
│   ├── manifest.json
│   └── runs/
│       └── <run_id>.factors.json
└── select/2026-06-05.b2/
    ├── run.json
    ├── candidates.json
    ├── ranked.json
    ├── feature_vectors.json   # 空候选或无模型时不落盘，清单中显式为 null
    └── display.json
```

## Intraday Artifact

盘中 key 多一个 `.intraday`：

```text
<runtime>/
├── candidates/2026-06-05.intraday.b2.json
├── factors/2026-06-05.intraday.b2/
│   ├── factors.json
│   ├── manifest.json
│   └── runs/
│       └── <run_id>.factors.json
└── select/2026-06-05.intraday.b2/
    ├── run.json
    ├── candidates.json
    ├── ranked.json
    ├── feature_vectors.json
    └── display.json           # 每行附带盘中实时行情 today_bar
```

同一交易日重复盘中运行会刷新同一组 artifact，不按时间戳创建新目录；发布新 `run.json` 后自动清理同目录下过期 `runs/*.factors.json`。

## 只读产物契约关系

- `run.json`：整批最后一步原子提交的批次清单（Manifest），包含 `schema_version = 2`、唯一 `run_id`、`provenance`、`factors_source` 与 `artifacts`（含各产物相对路径及 `sha256`）。
- `display.json`：`show` 与下游只读工作台的主输入，包含模型排名、原分/归一分、名称、行业、开仓门控评估（`entry_assessment`）及盘中 `today_bar`；不再含 `llm_*` 字段，且严禁任何下游覆写。
- `ranked.json`：模型排序后的候选列表（供 AKQuant 回测与下游消费）。
- `candidates.json`：不含 243 天历史 K 线数组的精简候选清单。
- `feature_vectors.json`：模型推理时的动态特征向量诊断（空候选日自动清理且清单中为 `null`）。
- `factors/<key>.<method>/runs/<run_id>.factors.json`：当次 `run` 实际使用的 `run_id` 隔离因子快照（免受并发 `screen --export-factors` 覆写 `factors.json` 污染）。
