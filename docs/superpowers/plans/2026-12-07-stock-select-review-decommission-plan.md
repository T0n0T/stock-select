# `stock-select` 复盘与画图功能拆除方案

日期：2026-12-07（修订版 v2；2026-12-08 实施收口）  
状态：已完成（Option A：Phase 1 + Phase 3a + Phase 3b 已在 `feat/readonly-selection-contract` 完成实施与验证；`stock-review` 独立平台另行推进）  
基线分支：`dev`（`ff56f76`）  
关联文档：[stock-review 需求清单（已迁出本仓库）](../../../../stock-review/docs/references/stock-review-workbench-requirements.md)

---

## 1. 背景、推进顺序与架构边界

当前 `stock-select` 同时承担了两类职责：
1. **量化选股与排序引擎**：行情加载、策略初筛（`b2` / `scm` / `pbm`）、因子计算（`rust-factor-library-v13`）、模型推理排序（`linear_json` / `lightgbm_text`）、市场环境与情绪周期门控、以及 Python 侧数据回填、训练、调参、AKQuant 回测与模型发布。
2. **多模态复盘与报告脚本**：K 线画图（`chart` + `scripts/render_charts.py`）、LLM 复盘任务生成（`review` + `llm_tasks.json`）、游资子代理读图流程规范、以及复盘结论合并与 HTML 报告（`review-merge` + `llm_report.html`）。

### 强制推进顺序（先契约、再跑通、后退役）

为避免“跨批次读错数据”和“候选瘦身改变因子计算”两类高风险回归，拆除**严禁一步到位直接删旧入口**，必须严格按以下三阶段推进：

1. **阶段一（修订并冻结只读契约 v1）**：在 `stock-select` 侧先补齐整批原子发布、唯一 `run_id`、`factors` 原子写与 `run` 隔离、合法缺字段与 `DisplayRow` 读兼容、盘中 `today_bar` 绑定，不删除旧复盘入口。
2. **阶段二（`stock-review` 真实产物跑通一期并停写旧回写）**：`stock-review` 消费 `stock-select` 真实产物与 `stock-cache` 跑通一期全部能力并完成切换验收后，**冻结并停用 `review-merge` 对 `display.json` 的回写**。
3. **阶段三（产物减负与退役旧复盘入口）**：完成候选瘦身（保住部分命中回退）、去重双写、删除旧复盘/画图模块、CLI 语义拆分与重命名（若盘中复盘排入 `stock-review` 二期，则旧盘中复盘入口推迟至二期验收后退役）。

### 拆除前后系统边界

```mermaid
flowchart LR
    subgraph BEFORE["拆除前：stock-select 混合职责"]
        B1["screen / run<br/>筛选 → 因子 → 模型排序 → 门控"]
        B2["select/ 写 ~6 MB 产物<br/>4.8MB candidates + 1.1MB 重复 factors<br/>+ llm_tasks / llm_annotations"]
        B3["chart → 读 275MB prepared Parquet<br/>→ uv run render_charts.py"]
        B4["子代理读图 → review-merge<br/>原地覆写 display.json + 写 llm_report.html"]
        B1 --> B2 --> B3 --> B4
    end

    subgraph AFTER["拆除后：单向依赖 + 单一写入所有权 + 整批原子发布"]
        DB[("stock-cache<br/>DuckDB / Quack（共享只读）")]
        subgraph SS["stock-select（独占写 runtime/）"]
            A1["screen / run<br/>纯选股、因子、排序、门控、record.csv"]
            A2["只读产物契约（整批 run_id 原子清单）<br/>select/ &lt; 50 KB + 原子 factors 快照"]
            A3["show（纯只读榜单）<br/>5 列模型排序 + 市场与门控摘要"]
            A1 --> A2 --> A3
        end
        subgraph SR["新工作台 stock-review（只读消费，写自有目录）"]
            W1["校验 run_id 整批一致性 + 直连查库画图<br/>+ 投资人子代理研判 + 报告"]
        end
        DB --> A1
        DB --> W1
        A2 -. "只读文件契约（严禁回写）" .-> W1
    end
```

---

## 2. 上游只读契约修订规范（`stock-select` Readonly Contract）

### 2.1 寻址与写入所有权红线

1. **根目录**：通过 `STOCK_SELECT_RUNTIME_ROOT` 指定（下游只读消费）。
2. **方法集合**：`method ∈ {"b2", "scm", "pbm"}`。
3. **产物键（`artifact_key`）**：
   - EOD 模式：`<YYYY-MM-DD>`（如 `2026-12-04`）；
   - 盘中模式：`<YYYY-MM-DD>.intraday`（如 `2026-12-04.intraday`，同日重复运行原地刷新）。
4. **选股结果目录**：`<RUNTIME_ROOT>/select/<artifact_key>.<method>/`。
5. **单一写入所有权（硬红线）**：`<RUNTIME_ROOT>/` 仅由 `stock-select` 写入。任何下游项目**严禁**向 `<RUNTIME_ROOT>/` 新增、修改或删除文件（特别是**严禁覆写 `display.json`**）。

### 2.2 整批原子发布、唯一 `run_id` 与就绪判定（解决跨批次混读）

> 现状缺陷：目前 [src/engine/run.rs:256-299](file:///home/tiger/Documents/agents/stock-select/src/engine/run.rs#L256-L299) 先写 `run.json`、最后写 `display.json`，同日重跑时新 `run.json` 与旧 `display.json` 会同时存在且皆可解析；无模型重跑不会清理旧 `feature_vectors.json`；[src/factors/artifact.rs:128](file:///home/tiger/Documents/agents/stock-select/src/factors/artifact.rs#L128) 采用非原子 `File::create` 直接截断覆写，且与 [src/screening/mod.rs:1017](file:///home/tiger/Documents/agents/stock-select/src/screening/mod.rs#L1017)（`screen --export-factors`）共用同一路径 `factors/<key>.<method>/factors.json`。

修订后的发布协议如下：

1. **每批次唯一 `run_id`**：每次 `run_selection()` 生成全局唯一 `run_id`（如 `<YYYYMMDDTHHMMSSfffZ>-<8位随机十六进制>`），写入本批次所有产物的 `ArtifactEnvelope.run_id`。
2. **因子文件原子写与运行快照隔离**：
   - 将 [src/factors/artifact.rs:128](file:///home/tiger/Documents/agents/stock-select/src/factors/artifact.rs#L128) 的 `write_pretty_json_file` 统一升级为**同目录临时文件 + 原子 `rename`**，避免并发读到截断 JSON；
   - `screen --export-factors` 与 `run` 继续原子维护 `factors/<key>.<method>/factors.json`（供训练 `ml/dataset/loader.py` 读取）；
   - 同时 `run_selection()` 将本次排序实际使用的因子快照原子写入**带 `run_id` 隔离的路径**（例如 `factors/<key>.<method>/runs/<run_id>.factors.json`，成功发布新清单后清理该目录过期的历史 `runs/*.factors.json`），并在最终批次清单中记录 `factors_source` 相对路径及 `sha256`——确保 `select/<key>.<method>/` 保持 `< 50 KB`，同时**彻底阻断 `screen --export-factors` 并发覆盖导致 `run` 引用到不一致因子文件**。
3. **无特征向量重跑清理陈旧文件**：当本次 `run` 未产生 `feature_vectors`（如无模型运行或空候选）时，在发布最终清单前删除目录内遗留的旧 `feature_vectors.json`，且在清单中显式声明 `"feature_vectors": null`。
4. **最终原子提交点（批次清单）**：
   - 将所有数据文件（`display.json`、`ranked.json`、可选 `feature_vectors.json`、`candidates.json` 及 `run_id` 因子快照）全部原子写入完成后，**最后一步原子发布 `run.json`** 作为整批提交清单（Manifest）。
   - `run.json` 必须包含 `run_id` 与 `artifacts` 清单，标明本次实际生成的每一个文件相对路径与 `sha256`（未生成项为 `null`）：

```json
{
  "schema_version": 1,
  "run_id": "20261204T093512104Z-a1b2c3d4",
  "method": "pbm",
  "artifact_key": "2026-12-04",
  "provenance": {
    "factor_library_version": "rust-factor-library-v13",
    "prepared_schema_version": 21,
    "model_sha256": "a7eacd9a..."
  },
  "factors_source": "factors/2026-12-04.pbm/runs/20261204T093512104Z-a1b2c3d4.factors.json",
  "artifacts": {
    "display": { "path": "select/2026-12-04.pbm/display.json", "sha256": "..." },
    "ranked": { "path": "select/2026-12-04.pbm/ranked.json", "sha256": "..." },
    "feature_vectors": { "path": "select/2026-12-04.pbm/feature_vectors.json", "sha256": "..." },
    "factors": { "path": "factors/2026-12-04.pbm/runs/20261204T093512104Z-a1b2c3d4.factors.json", "sha256": "..." }
  }
}
```

5. **下游就绪与一致性校验规则**：
   - 下游先读 `run.json`，获取 `run_id` 与 `artifacts` 清单，再逐一读取清单中非 `null` 的文件；
   - 每个已读文件必须同时校验：**`envelope.run_id == run.json.run_id`**（对 `factors` 校验 `sha256`）；
   - 若读期间恰逢同日重跑导致 `run_id` 或 `sha256` 不匹配，下游判定为“并发写入中”并执行有限次退避重试，**绝不静默混读跨批次数据**；
   - `rows == 0` 且清单完整属于合法空候选日。

### 2.3 合法缺字段契约与版本演进（兼容新旧读者）

#### 合法可缺失/可为空字段表

| 产物 | 字段 | 合法缺失 / `null` 场景 | 下游必须采取的语义 |
| --- | --- | --- | --- |
| `ArtifactEnvelope.provenance` | `model_sha256` | 无激活模型（如仅基础分排序或离线测试） | 允许缺失，不得当作契约错误 |
| `ArtifactEnvelope.provenance` | `routing_manifest_sha256` / `routed_model_sha256` | 非路由单模型或无模型 | 允许缺失 |
| `run.json` | `market_env_score`、`sentiment_cycle` | 盘中模式、未配置 DB 或当日 DB 市场状态不可用 | 报告显示“市场分/情绪周期不可用”，不阻断复盘 |
| `run.json` | `score_entry_policy` | 当前方法/模型未绑定开仓门控策略 | 按无门控模式展示 |
| `run.json` | `artifacts.feature_vectors` | 无激活模型或空候选日（`rows == 0`） | 显式为 `null`，不读取目录残留文件 |
| `display.json` `rows[]` | `name`、`industry` | DB 未命中该证券基础信息 | 允许 `null`，下游可从 `stock-cache` 补查或显示 `-` |
| `display.json` `rows[]` | `raw_model_score` | 无模型或历史旧缓存 | 允许缺失/`null`，回退展示 `model_score` |
| `display.json` `rows[]` | `entry_assessment` | 未配置门控、无模型、盘中或未校准日期 | 允许缺失/`null`，严禁视作 `open` |
| `display.json` `rows[]` | `today_bar` | EOD 模式（仅盘中模式存在）或旧历史盘中快照 | EOD 不要求；盘中缺失时标明“缺少选股时点盘中快照，视觉证据不足” |
| `feature_vectors.json` `rows[]` | `feature_names`、`values`、`model_key` | 不同模型特征维数可变；非路由模型 `model_key` 为 `null` | **必须按 `feature_names` 动态读取维数，严禁写死 24 维** |

#### `DisplayRow` 旧读者兼容与共享样例（关键防破坏点）

> 现状风险：[src/engine/types.rs:56](file:///home/tiger/Documents/agents/stock-select/src/engine/types.rs#L56) 中 `DisplayRow.llm_risk_flags` 当前**没有 `#[serde(default)]`**。若在 `schema_version = 1` 下直接删掉 `display.json` 中的 `llm_risk_flags`，旧版 Rust 二进制读取新版 `display.json` 会直接反序列化报错。

处理约定（分两步保兼容）：
1. **阶段一（v1 兼容过渡）**：
   - 先在 `stock-select` 为 `DisplayRow` 的 `llm_action` / `llm_risk_flags` / `llm_comment` 全部补上 `#[serde(default)]`（若缺失默认 `None` / `Vec::new()` / `None`）；
   - 在未升 `schema_version` 的阶段一，`display.json` 仍保持写入空兼容字段（`llm_action: null, llm_risk_flags: []`），让旧版 Rust 读者零破坏继续可读；
2. **阶段三（彻底移除 `llm_*` 字段）**：
   - 拆除 `DisplayRow` 的 `llm_*` 字段时，同步将 `SELECTION_ARTIFACT_SCHEMA_VERSION` 升级至 `2`（或在确认全环境已无未加 `#[serde(default)]` 的旧二进制后维持 `1`——**推荐升级为 `schema_version = 2` 以获得显式机器校验边界**）；
   - 同时在测试目录沉淀一份**共享契约样例夹具（旧版无 `run_id` 带 `llm_*` 的 v1 样例 vs 修订版带 `run_id` / 无 `llm_*` / 含合法缺字段样例）**，供 `stock-select` 与 `stock-review` 共同校验。

**共享样例对比（单行精简示意）**：

旧版 v1（兼容读取目标，无 `run_id`、可能缺 `raw_model_score`/`entry_assessment`、含 `llm_*`）：
```json
{
  "schema_version": 1,
  "method": "pbm",
  "artifact_key": "2026-12-04",
  "rows": [
    {
      "code": "600335.SH",
      "name": "国机汽车",
      "industry": "汽车服务",
      "model_rank": 1,
      "model_score": 1.0,
      "llm_action": null,
      "llm_risk_flags": []
    }
  ]
}
```

修订契约版（阶段三清理后，带 `run_id`、无 `llm_*`、盘中可选 `today_bar`）：
```json
{
  "schema_version": 2,
  "run_id": "20261204T093512104Z-a1b2c3d4",
  "method": "pbm",
  "artifact_key": "2026-12-04.intraday",
  "provenance": {
    "factor_library_version": "rust-factor-library-v13",
    "prepared_schema_version": 21,
    "model_sha256": "a7eacd9a..."
  },
  "rows": [
    {
      "code": "600335.SH",
      "name": "国机汽车",
      "industry": "汽车服务",
      "model_rank": 1,
      "model_score": 1.0,
      "raw_model_score": 0.595348,
      "entry_assessment": {
        "action": "observe",
        "reason": "当前情绪周期暂停开仓",
        "research": false
      },
      "today_bar": {
        "trade_date": "2026-12-04",
        "quote_time": "2026-12-04T14:25:00+08:00",
        "price_basis": "raw_live_asof_pick_date",
        "ref_adj_factor": 12.3456,
        "open": 10.12,
        "high": 10.68,
        "low": 10.05,
        "close": 10.55,
        "vol": 128450.0,
        "amount": 134562.8
      }
    }
  ]
}
```

### 2.4 盘中 `today_bar` 绑定与单位契约

在盘中模式下，`today_bar` **必须直接来自该次 `run` 排序实际使用的实时行情快照**（[src/intraday.rs:323-408](file:///home/tiger/Documents/agents/stock-select/src/intraday.rs#L323-L408)），禁止下游稍后重拉行情导致“图表与原分对应不同盘面”。字段口径固定为：
- `trade_date`：`YYYY-MM-DD`，等于本次 `pick_date`；
- `quote_time`：带东八区偏移的 ISO 8601 时间戳（`YYYY-MM-DDTHH:MM:SS+08:00`，时区固定 `Asia/Shanghai`）；
- `price_basis`：固定 `"raw_live_asof_pick_date"`（当日实时未复权价格，即以 `pick_date` 为基期的价格）；
- `ref_adj_factor`：`f64`（可选），取自 `T-1` 最新 `adj_factor`（用于与 `stock-cache` 历史 `*_qfq` 或 `adj_factor` 换算对齐）；
- `open` / `high` / `low` / `close`：人民币元；
- `vol`：**手**（`100 股/手`，已按 `RT_K_VOLUME_TO_DAILY_VOL = 100.0` 换算，与 `stock_stk_factor_pro.vol` 严格一致）；
- `amount`：**千元**（已按 `RT_K_AMOUNT_TO_DAILY_AMOUNT = 1000.0` 换算，与 `stock_stk_factor_pro.amount` 严格一致）。

### 2.5 显式反契约（下游禁止依赖项）

- **禁止读取 `runtime/prepared/*.parquet`**：内部缓存（~275 MB/天、schema 21、30 天自动滚动清理）。
- **禁止依赖 `display.json` 中的 `llm_*` 字段**。
- **禁止假设 `select/<key>.<method>/candidates.json` 包含 243 天历史 K 线序列**。
- **禁止反向耦合内部 Rust crate 或 Python `ml.*` 内部函数**；禁止篡改模型排序与门控结果。

---

## 3. `stock-select` 精确拆除、减负与改名清单

### 3.1 直接删除的文件与模块（阶段三执行）

| 类型 | 路径 | 原职责 | 说明 |
| --- | --- | --- | --- |
| Rust 模块 | `src/charts/mod.rs`、`src/charts/renderer.rs` | `ChartRenderer`、`deterministic_chart_path`、调用外部画图进程 | 在 `src/lib.rs` 中移除 `pub mod charts;` |
| Rust 模块 | `src/review/html.rs` | `ReviewHtmlRenderer`（生成 `llm_report.html`、读 `llm_raw/*.json`、拼图片路径） | 从 `src/review/mod.rs` 移除 |
| Rust 模块 | `src/engine/llm.rs` | `merge_llm_annotations`、`final_action_for_annotation` | 从 `src/engine/mod.rs` 移除 |
| Python 脚本 | `scripts/render_charts.py` | `matplotlib` + `mplfinance` 渲染日线 PNG | 移交给新工作台参考/重写 |
| Skill 文档 | `.agents/skills/stock-select/references/youzi-subagent-review.md` | 游资子代理读图流程与 Prompt 口径 | 移交给新工作台重构 |
| 集成/单测 | `tests/cli_review_flow.rs`、`tests/engine_llm.rs` | `chart` / `review` / `review-merge` / HTML / LLM 合并测试 | 整文件删除 |

### 3.2 Rust CLI 拆除、保护区与行为/名称迁移（`src/main.rs`）

| 命令 / 区域 | 变更动作 | 精确范围与说明 |
| --- | --- | --- |
| `Commands::Chart`（`chart`） | **阶段三删除** | 移除 `run_chart_command` 与 `ArtifactCommandArgs`（若盘中推迟至 `stock-review` 二期，则推迟到二期后退役） |
| `Commands::Review`（`review`） | **阶段三删除** | 移除 `run_review_command`、`ReviewArgs`、`ReviewTaskMetadata`、`REVIEW_TASK_INSTRUCTION`、`write_review_task_artifacts`、`write_empty_review_task_artifacts` |
| `Commands::ReviewMerge`（`review-merge`） | **阶段二末停用、阶段三删除** | `stock-review` 一期验收后立即停止调用 `review-merge` 回写 `display.json`，阶段三移除 `run_review_merge_command` 与 `read_annotations` |
| `RunArgs` 与 `run_selection_command` | **精确精简（严格保护 `record.csv`）** | • 删除 `RunArgs` 中的 `--chart-workers`、`--llm-review-limit`；<br>• 删除 `src/main.rs:550-559`（`ArtifactCommandArgs` 构造）与 `src/main.rs:571-631`（画图与写 `llm_tasks.json`/`llm_annotations.json`）；<br>• **明确移出删除范围（严禁触动）**：`src/main.rs:560-570` 与 `645-697` 的 `artifact_key`/`paths`/`maybe_update_run_record`，完整保住 `--record` 与 `STOCK_SELECT_RECORD_METHODS` 环境配置两条入口（由 [tests/cli_run.rs:657](file:///home/tiger/Documents/agents/stock-select/tests/cli_run.rs#L657) 持续回归） |
| `Commands::Show`（新）与 `Commands::ReviewList`（过渡） | **行为拆清 + 过渡退役** | • 现状 [src/main.rs:1129-1239](file:///home/tiger/Documents/agents/stock-select/src/main.rs#L1129-L1239) 中 `review-list` 在缺缓存或带 `--recompute` 时会触发完整筛选、排序和写 `record.csv`；<br>• **新命令 `show`**：定位为**纯只读榜单查看器**（只读取已有 `display.json` + `run.json` 展示 5 列 `排名 \| 代码 \| 名称 \| 行业 \| 开仓 / 原分` 与市场/门控摘要；若产物不存在则明确提示先执行 `stock-select-rs run`）；所有筛选/重算/写记录统一收口至 `stock-select-rs run`；<br>• **过渡入口 `review-list`**：不作简单 alias 静默改行为，而是在阶段一至阶段二保留原 `review-list`（含旧参数、自动补跑与 6 列 TSV）并输出 deprecation 警告，**在 `stock-review` 一期切换验收完成且全部调用方迁移后（阶段三收口提交）统一退役** |
| `Commands::CleanIntraday` | **阶段三精简** | `find_intraday_runtime_artifacts` 目录列表去掉 `charts`（保留 `candidates`、`prepared`、`factors`、`select`） |
| 环境变量 | **阶段三删除** | 移除 `STOCK_SELECT_CHART_RENDERER` |
| 内部模块重命名 | **阶段三整理** | `src/review/table.rs` 重命名为 `src/display/table.rs`（`SelectionTableFormatter`、`SelectionContextSummary`、`DisplayOutputFormat`） |

### 3.3 产物减负与部分命中回退保护（关键防回归点）

| 优化点 | 涉及位置 | 风险与精准改法 | 收益 |
| --- | --- | --- | --- |
| **1. 候选瘦身（保住部分命中回退）** | [src/engine/run.rs:103-131](file:///home/tiger/Documents/agents/stock-select/src/engine/run.rs#L103-L131)、[486-534](file:///home/tiger/Documents/agents/stock-select/src/engine/run.rs#L486-L534) | **高风险点**：即使 `prepared_context` 存在，只要 `--candidates-path` 中有**个别候选缺少当日行情**（`candidate_from_prepared` 返回 `None`），整批都会回退到 `CandidatePayloadFactorProvider`，且此前依赖 `inject_prepared_history_if_available` 为其他已命中候选补齐历史。<br>**精准改法**：将 `inject_prepared_history_if_available(&mut candidates, prepared_context.as_ref())` **移入 `factor_rows_from_prepared_context(...)` 实际返回 `None` 的回退分支内**（只在真正触发回退时在内存为已命中候选注入历史，正常 `Some(rows)` 路径零序列化开销）；落盘 `select/` 时不写入 243 天含 `db_factors` 的历史（仅保留精简候选信息或省略，见第 6 节拍板项）。 | 100% 保持部分命中回退时因子、原分与排名一致；正常 `run` 省去 ~4.8 MB 历史序列化与写盘 |
| **2. 消除 `select/*/factors.json` 双写** | [src/engine/run.rs:162-169](file:///home/tiger/Documents/agents/stock-select/src/engine/run.rs#L162-L169)、[270-276](file:///home/tiger/Documents/agents/stock-select/src/engine/run.rs#L270-L276) | 删除 `select/<key>.<method>/factors.json` 重复落盘；因子统一写入 `factors/<key>.<method>/`（含 `run_id` 隔离快照 + 原子写），在 `run.json` 中通过 `factors_source` 与 `artifacts.factors.sha256` 关联。 | `select/<key>.<method>/` 单日体积稳定 `< 50 KB`，并避免与 `screen --export-factors` 竞争覆盖 |
| **3. 清理 `SelectionRunPaths` / `RuntimeLayout` / `DisplayRow`** | `src/engine/artifacts.rs`、`src/context.rs`、`src/engine/types.rs` | 阶段一先为 `DisplayRow.llm_*` 补全 `#[serde(default)]` 并引入 `run_id` 与清单校验；阶段三移除 `LlmAnnotation`、`llm_tasks_path`、`llm_annotations_path`、`charts_dir`、`chart_output_dir`、`select/factors_path` 及 `DisplayRow` 的 `llm_*` 字段（同步升级 `schema_version = 2`）。 | 彻底隔离新旧 schema，无静默反序列化崩溃 |
| **4. 明确 `prepared` cache 内部定位** | `src/main.rs:480, 1166` | 短期保留 `prepared` cache 作为 `auto-screen → run_selection` 与同日跨方法（`b2`/`scm`/`pbm`）内部共享加速缓存，但彻底移出外部契约；后续可按需评估内存透传 `PreparedDataset`。 | 保住同日多方法性能，同时解耦外部依赖 |

### 3.4 Python `ml/` 侧处理

| 路径 | 现状 | 处理方案 |
| --- | --- | --- |
| `ml/review/recurring_candidates.py`、`scripts/review_recurring_candidates.py`、`ml/cli.py:73-75` | 读取 `review-list` TSV + 历日 `runtime/candidates/<date>.<method>.json` 还原近 N 日重复入选轨迹（注意：`record.csv` 按 `code` 去重只保留最新一条，无法替代历日 `candidates/`） | **推荐随复盘一起迁入 `stock-review` 一期（P0）**，待 `stock-review` 一期验收通过后，在阶段三从 `stock-select` 删除 `ml/review/`、`scripts/review_recurring_candidates.py` 及 `stock-select-ml review` 命令组 |
| `ml/dataset/loader.py:191-280`、`ml/dataset/schema.py:40-45` | `load_selection_rows`（`--source select`）读 `select/*/run.json`、`select/*/display.json` 与 `runtime/factors/*/factors.json` | 升级 `_read_selection_payload` 兼容 `schema_version = 2` 与 `run_id` 清单，保持 `llm_action`/`risk_flags` 空值兜底，确保 `--source select` 回归全绿 |

### 3.5 受影响测试、Skill 与文档完整清单

- **Rust 测试**：
  - 删除：`tests/cli_review_flow.rs`、`tests/engine_llm.rs`
  - 新增/扩充：
    - 整批发布一致性测试（并发读取、模拟写入中断、有模型 → 无模型同日重跑清除旧 `feature_vectors.json`、`screen --export-factors` 与 `run` 交叉写入不污染 `factors_source`）；
    - 部分命中 `--candidates-path` 夹具对拍测试（拆分前后因子、原分、排名逐项一致）；
    - 旧版 v1 与修订版共享样例反序列化兼容测试；
  - 修改：
    - `tests/cli_run.rs`（删除 `write_fake_chart_renderer` 与 `llm_review_limit` 图表断言；**明确保留 `L657` 附近 `record.csv` 环境配置与 `--record` 回归测试**）
    - `tests/cli_review_list.rs`（新增 `show` 纯只读 5 列测试；阶段三随 `review-list` 退役同步精简或重命名为 `tests/cli_show.rs`）
    - `tests/current_methods.rs`（[L67-L75](file:///home/tiger/Documents/agents/stock-select/tests/current_methods.rs#L67-L75) 更新 CLI 子命令列表，移除已删 `review`/`review-merge`/`chart`，替换 `review-list` 为 `show`）
    - `tests/engine_types.rs`（[L47-L68](file:///home/tiger/Documents/agents/stock-select/tests/engine_types.rs#L47-L68) 移除 `LlmAnnotation` 引用，改为验证 `DisplayRow` 与 `RankedCandidate` 及 `today_bar` 序列化）
    - `tests/engine_presentation.rs`（更新为 5 列对齐与 TSV 断言）
    - `tests/cli_clean_intraday.rs`（去掉 `charts/` 夹具与数量断言）
    - `tests/engine_artifacts.rs`、`tests/run_record.rs`、`src/context.rs`、`src/main.rs` 内联单测（适配新 `DisplayRow`、`run_id`、`RuntimeLayout`）
- **Python 测试**：
  - 修改：`tests/test_stock_select_skill.py`（移除游资/子代理/`llm_tasks`/`llm_report.html`/`review-merge` 断言，守护纯选股 CLI Skill）
  - 修改：`tests/test_dataset_labels_and_loader.py` / `tests/test_rank_dataset.py`（补充 `--source select` 读取新版 `run.json`/`display.json` 回归）
  - 退役（阶段三）：`tests/test_review_recurring_candidates.py` 及 `tests/test_ml_cli.py` / `tests/test_ml_architecture.py` 中 `ml.review` 引用
- **Skill 与文档**：
  - 删除：`.agents/skills/stock-select/references/youzi-subagent-review.md`
  - 更新：`README.md`（[L44](file:///home/tiger/Documents/agents/stock-select/README.md#L44) 等处同步 `show` 与新架构）、`.agents/skills/stock-select/SKILL.md`、`references/cli-workflow.md`、`references/runtime-layout.md`、`docs/architecture.md`、`docs/workflow.md`、`docs/model.md`、`docs/roadmap.md`

---

## 4. 历史复盘产物归档与停写规则

旧版 `runtime/select/<key>.<method>/llm_report.html` 通过相对路径 `../../charts/<key>.<method>/<code>_day.png` 引用 PNG（[src/review/html.rs:113-193](file:///home/tiger/Documents/agents/stock-select/src/review/html.rs#L113-L193)），并关联同目录 `llm_raw/*.json` 与 `llm_annotations.json`：

1. **`review-merge` 停写时点**：在 `stock-review` 一期切换验收通过当日，立即停止对任何新日期执行 `stock-select-rs review-merge`，冻结 `runtime/select/*/display.json` 只由 `stock-select-rs run` 写入。
2. **历史产物处置（严禁拆散删除）**：
   - 阶段三代码拆除**不自动删除**磁盘上既有的 `runtime/charts/` 与 `runtime/select/*/llm_*` 历史文件；
   - 如需清理 `runtime/` 空间，必须将历史 `select/*/llm_{report.html,tasks.json,annotations.json,raw/}` 与对应的 `charts/<key>.<method>/` **保持相对目录结构成对归档**至只读归档目录（例如 `runtime/archive/legacy-review/`），确保历史 HTML 报告仍可直接打开查看图片。

---

## 5. 分阶段 TDD 实施计划与切换验收矩阵

```mermaid
flowchart LR
    P1["Phase 1：修订并冻结只读契约<br/>run_id + 末步原子 run.json 清单<br/>原子写 factors + run 快照隔离<br/>DisplayRow serde(default) + 盘中 today_bar<br/>保留全部旧入口"]
    P2["Phase 2：stock-review 一期跑通与切换验收<br/>消费真实产物 + 直连 stock-cache<br/>通过切换对拍矩阵<br/>停用 review-merge 回写"]
    P3A["Phase 3a：stock-select 产物减负<br/>历史注入下沉至回退分支<br/>去 select/factors.json 双写<br/>部分命中夹具对拍验收"]
    P3B["Phase 3b：退役旧入口与语义收口<br/>删 charts / html / llm / render_charts<br/>推出只读 show，退役 review-list<br/>schema_version 升至 2 + 文档与 Skill 收口"]
    P1 --> P2 --> P3A --> P3B
```

### 切换验收矩阵（Phase 2 → Phase 3 放行门禁）

在隔离临时 `runtime` 中装入与线上完全一致的活动模型与门控配置（`runtime/models/{b2,scm,pbm}`，见 [src/engine/inference.rs:475](file:///home/tiger/Documents/agents/stock-select/src/engine/inference.rs#L475)），必须全部通过以下核验：

| 验收项 | 验证场景与通过标准 |
| --- | --- |
| **三方法生产对拍** | 对 `b2`、`scm`、`pbm` 运行同一交易日，对拍改动前后的候选列表、`raw_model_score`、`model_score`、`model_rank`、`entry_assessment` 100% 一致 |
| **部分命中回退对拍** | 构造 `--candidates-path` 部分命中 `prepared_context`、个别候选缺失当日行的夹具，验证改动前后因子矩阵、原分与排名完全一致 |
| **整批一致性与并发安全** | 覆盖：① 并发读 `run.json` + 产物遇到 `run_id` 切换不发生静默混读；② 模拟写盘中断不破坏旧完整批次；③ 有模型重跑切换为无模型时旧 `feature_vectors.json` 不被误读；④ `screen --export-factors` 与 `run` 交叉执行不污染 `factors_source` |
| **空候选日** | `rows == 0` 正常生成完整批次清单（`artifacts.feature_vectors = null`），`show` 与 `stock-review` 均优雅展示无候选 |
| **Python `--source select` 兼容** | 运行 [ml/dataset/loader.py:242](file:///home/tiger/Documents/agents/stock-select/ml/dataset/loader.py#L242) 覆盖新旧 `select/` 目录，验证样本行、标签与列结构无回归 |
| **`record.csv` 双入口保活** | 验证 `run --record` 与 `STOCK_SELECT_RECORD_METHODS` 环境配置均正常更新 `record.csv` |
| **体积指标** | 减负完成后单日 `select/<key>.<method>/` 总目录体积 `< 50 KB` |
| **常规测试门禁** | `cargo fmt --check`、`cargo check --examples --tests`、`cargo test --locked`、`factor-manifest` 字节一致、`uv run --extra backtest python -m unittest discover -s tests -p "test_*.py"` 全绿 |

---

## 6. 待审阅拍板清单

1. **新只读命令名**：选 **`show`**（纯只读 5 列榜单，重算统一走 `run`）是否认可？
2. **盘中复盘排期与退役联动**：`stock-review` 一期就承接盘中复盘（含 `today_bar`），还是盘中延至二期（相应推迟 `stock-select` 旧盘中 `review/chart/review-merge --intraday` 的退役）？
3. **阶段三 `schema_version` 策略**：移除 `DisplayRow` 的 `llm_*` 字段时，确认将 `SELECTION_ARTIFACT_SCHEMA_VERSION` 升至 **`2`**（让任何旧 Rust 二进制显式报错而非字段解析错位）？
4. **`select/<key>.<method>/candidates.json` 去留**：阶段三瘦身后是保留 ~2 KB 精简文件（`code`/`signal`/`close`/`turnover_n`），还是彻底移除、只保留 `runtime/candidates/<key>.<method>.json`？
5. **历史复盘产物处置**：在 `runtime/` 原地只读保留旧 `charts/` 与 `llm_*`，还是迁移至 `runtime/archive/legacy-review/` 成对归档？
