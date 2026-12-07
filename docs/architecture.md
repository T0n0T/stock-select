# stock-select CLI 架构

## 总览

`stock-select-rs` 是一个 Rust CLI 工具，用于 A 股选股筛选、排序和复盘。核心流程是 **screen → factor → rank → display**，生产排序由 `ModelRegistry` 按 `model_format` 分发 **`linear_json`**（短窗滚动线性排序）与 **`lightgbm_text`**（LightGBM 排序）两种模型格式并执行批量推理。

```mermaid
flowchart LR
    A["screen<br/>(候选池)"] --> B["factor<br/>(因子)"]
    B --> C["rank<br/>(排序)"]
    C --> D["display<br/>(展示)"]
    B -.-> E["factor artifact<br/>runtime/factors/"]
    D -.-> F["display.json<br/>llm_tasks.json<br/>charts/"]
```

## 二进制

```text
binary: stock-select-rs
source: src/main.rs
```

编译后安装在 `~/.cargo/bin/stock-select-rs`。

## 子命令

| 命令 | 功能 |
|------|------|
| `screen` | 筛选候选股，可选导出因子与写 prepared cache |
| `run` | 完整流水线：screen → 环境评估 → selection（因子/补数/推理/门控）→ chart → review task |
| `review` | 从已有 display 生成 LLM task |
| `review-list` | 查看排序结果（含环境/情绪/门控摘要与开仓状态） |
| `review-merge` | 合并人工/LLM 复盘 annotation 并生成图文报告 |
| `chart` | 生成 K 线图表 |
| `clean-intraday` | 清理盘中临时缓存与产物 |
| `model-predict` | 用已加载模型对指定特征矩阵离线批量推理（用于跨语言 parity 校验） |
| `factor-manifest` | 导出 Rust 单一真源 `FactorManifest` JSON（与 `ml/contracts/factor_manifest.json` 对齐） |
| `market-regime` | 计算并返回指定交易日市场状态与情绪周期上下文 |
| `completions` | shell 补全 |
### screen

```bash
stock-select-rs screen --method b2 --pick-date 2026-06-05
stock-select-rs screen --method b2 --pick-date 2026-06-05 --export-factors
```

- 从 `DUCKDB_PATH` 指向的本地 DuckDB 文件或 Quack 服务获取 stock-cache 行情数据
- 计算技术指标（均线、MACD、量价等）
- 按选股规则筛选候选股
- 写入 `runtime/candidates/<date>.<method>.json`
- `--export-factors` 额外导出因子到 `runtime/factors/`

当前所有入口仅支持 `b2`、`scm`、`pbm`；旧策略及历史产物兼容代码已删除。各方法的股票池过滤和策略条件见 [选股筛选方法过滤条件](screening-methods.md)。SCM 与 PBM 使用独立模型目录。

### run

```bash
stock-select-rs run --method b2 --pick-date 2026-06-05
stock-select-rs run --method b2 --llm-review-limit 5 --pick-date 2026-06-05
```

完整流水线：
1. **auto-screen** — 内部调用 screen（`export_factors: false`）
2. **环境评分** — 用上证指数/国证 2000 评估市场状态（weak / neutral / strong）
3. **selection**：
   - 加载候选 → 注入 prepared history → 计算因子 → 模型推理 → 排序 → 写 display artifact
4. **chart** — 为 top N 候选生成 K 线 PNG
5. **review task** — 生成 LLM 复盘任务文件

输出到 `runtime/select/<date>.<method>/`：
- `run.json` — 运行元信息
- `candidates.json` — 候选列表
- `factors.json` — 因子矩阵
- `ranked.json` — 排序结果
- `display.json` — 展示行（含 model_rank, model_score, llm_action 等）
- `feature_vectors.json` — 特征向量（用于调试）
- `llm_tasks.json` — LLM 复盘任务
- `llm_annotations.json` — 子代理/人工复盘 annotation
- `llm_report.html` — `review-merge` 生成的图文复盘报告
- `llm_raw/<code>.json` — 单票子代理原始复盘内容

### review-list

```bash
stock-select-rs review-list --method scm --pick-date 2026-06-05 --limit 20
```

默认在终端显示按中文显示宽度对齐的表格；管道和重定向时输出六列 TSV，也可用 `--format table|tsv` 显式指定。第五列显示开仓状态与原始分数（无开仓评估时显示模型评分），第六列为 LLM 符号：

```text
排名  代码      名称      行业  开仓 / 原分       LLM
  1   000001  平安银行  银行  观察 | +0.228483  -
```

- `排名` — 模型排序位置（1-based）
- `开仓 / 原分` — 开仓评估及原始模型分；未配置开仓评估时显示模型评分
- `LLM` — 短线符号：`↑` 看多、`→` 谨慎、`↓` 看空、`-` 未复盘

### review / review-merge

```bash
stock-select-rs review --method b2 --pick-date 2026-06-05 --limit 5
stock-select-rs review-merge --method b2 --pick-date 2026-06-05
```

- `review` 从 `display.json` 生成 `llm_tasks.json`，包含 `chart_path`、建议的 `raw_response_path`、`llm_report_path` 和游资/短线读图提示
- `review-merge` 将填写的 `llm_annotations.json` 合并回 display，并生成 `llm_report.html`

### chart

```bash
stock-select-rs chart --method b2 --pick-date 2026-06-05 --chart-workers 4
```

生成 K 线图（含 MA25、中道/中轨、MACD、成交量）到 `runtime/charts/<date>.<method>/`。

### 通用参数

| 参数 | 说明 |
|------|------|
| `--method` | 筛选方法，当前 `screen` 支持 `b2` / `scm` / `pbm`，默认 `b2` |
| `--pick-date` | 交易日（默认取当前日期） |
| `--intraday` | 盘中模式 |
| `--runtime-root` | runtime 根目录（默认 `~/.agents/skills/stock-select/runtime`） |
| `--dsn` | DuckDB 文件路径或 Quack URI；默认读取 `DUCKDB_PATH` |
| `--pool-source` | 候选池来源（`turnover-top` 等） |
| `--pool-file` | 自定义股票池文件 |

## 配置优先级

```text
CLI 参数  >  shell 环境变量  >  当前目录 .env
```

关键环境变量：

| 变量 | 说明 |
|------|------|
| `STOCK_SELECT_RUNTIME_ROOT` | runtime 根目录 |
| `DUCKDB_PATH` | stock-cache DuckDB 文件路径或 Quack URI |
| `QUACK_AUTH_TOKEN` | Quack 认证 token |
| `QUACK_SSL_FINGERPRINT` | Quack TLS 服务端指纹，可选 |
| `QUACK_DISABLE_SSL` | 设置为 `true` 时使用 HTTP；不可与 TLS 指纹同时设置 |
| `TUSHARE_TOKEN` | Tushare API token |
| `STOCK_SELECT_PREPARED_CACHE_LIMIT` | EOD prepared cache 最多保留数量，默认 30；盘中 cache 不计入 |
| `STOCK_SELECT_RECORD_LIMIT` | 每次 `update_run_record` 最多写入排名前 N 条，默认 30 |
| `STOCK_SELECT_BIN` | 二进制路径（用于脚本） |

## Runtime 目录布局

```mermaid
flowchart TD
    ROOT["runtime/"] --> CAND["candidates/&lt;date&gt;.&lt;method&gt;.json"]
    ROOT --> FACT["factors/&lt;date&gt;.&lt;method&gt;/<br/>factors.json · manifest.json"]
    ROOT --> SELECT["select/&lt;date&gt;.&lt;method&gt;/<br/>run · candidates · factors · ranked · display<br/>feature_vectors · llm_tasks · llm_annotations"]
    ROOT --> CHART["charts/&lt;date&gt;.&lt;method&gt;/<br/>&lt;code&gt;_day.png"]
    ROOT --> MODELS["models/b2 · scm · pbm/<br/>weights.json 或 model.txt · model_metadata.json<br/>（可选 model_routing.json）"]
    MODELS --> ARCHIVE["models/archive/&lt;method&gt;/&lt;version&gt;/"]
    ROOT --> PREP["prepared/<br/>&lt;date&gt;.parquet · &lt;date&gt;.context.parquet · &lt;date&gt;.meta.json<br/>Parquet schema 21"]
    ROOT --> ENV["environment/daily/"]
```

# 运行时架构全图

```mermaid
flowchart TD
    subgraph CLI["CLI Entry (src/main.rs)"]
        CMD["Commands"]
        CMD --> SCREEN["screen"]
        CMD --> RUN["run<br/>(全流水线)"]
        CMD --> REVIEW["review"]
        CMD --> RL["review-list"]
        CMD --> RM["review-merge"]
        CMD --> CHART["chart"]
        CMD --> CI["clean-intraday"]
        CMD --> MP["model-predict"]
        CMD --> FM["factor-manifest"]
        CMD --> MR["market-regime"]
    end

    %% ── screen 子命令 ──
    SCREEN --> SCR["run_db_native_screen_with_loader()<br/>src/screening/"]
    SCR --> POOL{"pool_source"}
    POOL -->|turnover-top| TOP["fetch turnover_top N<br/>from stock-cache DuckDB"]
    POOL -->|custom| POOLF["读取 pool_file"]
    TOP --> WINDOW["fetch_db_native_daily_window()<br/>stock-cache DB-native<br/>约 252 个交易日窗口<br/>src/db/"]
    POOLF --> WINDOW
    WINDOW --> LOCAL["enrich_local_market_factors()<br/>boll_width / bias / roc / mtm / psy / wr"]
    LOCAL --> IND["映射 DB 指标并补必要本地序列<br/>KDJ / MACD / rolling / CZSC / ZX"]
    IND --> PREP["write_prepared_cache()<br/>仅 screen --write-prepared-cache 或 run 自动筛选时写入<br/>Parquet schema 21 → runtime/prepared/*.parquet"]
    PREP --> STRAT{"策略筛选"}
    STRAT -->|b2| B2STRAT["run_b2_strategy_from_refs()<br/>src/strategies/b2.rs"]
    STRAT -->|scm| SCMSTRAT["run_scm_strategy_from_refs()<br/>src/strategies/scm_pbm.rs"]
    STRAT -->|pbm| PBMSTRAT["run_pbm_strategy_from_refs()<br/>src/strategies/scm_pbm.rs"]
    B2STRAT --> CAND["candidates JSON<br/>→ runtime/candidates/"]
    SCMSTRAT --> CAND
    PBMSTRAT --> CAND
    CAND --> EXP{"--export-factors"}
    EXP -->|yes| EFACT["build_candidate_factor_rows_from_refs()<br/>→ runtime/factors/"]
    EXP -->|no| SDONE["screen 完成"]

    %% ── intraday 路径 ──
    SCREEN -.->|intraday| RT["TushareRestProvider<br/>fetch_rt_k() 实时快照<br/>src/intraday.rs"]
    RT --> IWINDOW["build_intraday_market_rows_with_macd_states()<br/>实时日/周/月 MACD"]
    IWINDOW -.-> PREP

    %% ── run 全流水线 ──
    RUN --> RPICK["resolve_pick_date()"]
    RPICK --> ASCREEN["auto-screen<br/>ScreenRequest{export_factors:false}"]
    ASCREEN --> CAND
    ASCREEN --> ENV["resolve_command_environment()<br/>src/environment/"]
    ENV --> ENVEVAL{"手动指定?"}
    ENVEVAL -->|manual_state| MREC["upsert manual EnvironmentRecord"]
    ENVEVAL -->|自动| EVAL["ensure_market_environment()<br/>双指数趋势 + TSP + 情绪周期<br/>→ weak / neutral / strong"]
    EVAL --> PERSIST["persist → runtime/environment/daily/"]
    MREC --> ENVDONE["ResolvedEnvironment"]
    PERSIST --> ENVDONE

    ENVDONE --> SEL["run_selection()<br/>src/engine/run.rs"]

    subgraph SELECTION["Selection Engine"]
        SEL --> SPEC["MethodSpec::for_method()<br/>src/methods/mod.rs"]
        SPEC --> MART["ModelRegistry::resolve_and_load()<br/>→ runtime/models/{method}/<br/>（单模型或 model_routing.json）"]
        MART --> LOADM["RankingModel 批量接口<br/>lightgbm_text / linear_json<br/>加载期内存字节计算 model_sha256"]
        LOADM --> RCAND["read_candidates()"]
        RCAND --> PCACHE["load_prepared_selection_cache_for_mode()<br/>流式聚合全市场状态 + 仅解码候选股"]
        PCACHE --> INJENV["inject_environment_factor() +<br/>history_payloads_by_code() 单遍注入"]
        INJENV --> FACTROW["FactorPipeline::for_method()<br/>src/factors/pipeline.rs"]

        subgraph FACTORS["Static FactorPipeline &amp; Enricher"]
            FACTROW --> PROF["FactorProfile::history_families()<br/>编译期静态 14 Family 顺序装配"]
            PROF --> HIST["StockHistoryView 零拷贝视图<br/>+ FactorWriter 唯一键/覆盖守卫"]
            HIST --> ENRICH["registered_enrichers()<br/>cyq_perf → cyq_chips<br/>按模型特征与 post_rerank 按需触发"]
        end

        ENRICH --> WRFACT["FactorArtifactWriter 写出因子产物<br/>→ runtime/factors/{date}.{method}/factors.json"]
        WRFACT --> RANK["score_batch() 批量推理<br/>+ BatchPreprocessor (day_zscore/day_rank)"]
        RANK --> POST["MethodSpec::post_rerank<br/>（仅 B2 启用 CYQ 后置调整）"]
        POST --> SORT["sort by model_score ↓ → assign model_rank"]
        SORT --> ENTRY["EntryPolicy / score_entry_policy<br/>（基于 model_rank、model_score 与市场状态）<br/>CLI 覆盖 &gt; metadata 绑定 &gt; MethodSpec 默认"]
        ENTRY --> DROW["display_rows()<br/>merge name/industry"]
    end

    DROW --> WART["ArtifactStore 原子写入 → runtime/select/{date}.{method}/<br/>run.json / candidates.json / factors.json<br/>ranked.json / display.json / feature_vectors.json"]

    WART --> CHARTBLK["ChartRenderer (src/charts/)"]
    CHARTBLK --> CHIST["load_chart_histories()<br/>从 prepared cache 取日线"]
    CHIST --> CREND["uv run scripts/render_charts.py<br/>→ runtime/charts/{date}.{method}/"]

    CREND --> REVBLK["ReviewHtmlRenderer / llm_tasks.json<br/>src/review/"]
    REVBLK --> LLMT["→ llm_tasks.json<br/>含 chart_path / 复盘提示"]

    %% ── LLM 复盘回路 ──
    LLMT -.-> SUBAGENT["子代理复盘<br/>逐票填 annotation"]
    SUBAGENT -.-> LLMANN["→ llm_annotations.json"]
    LLMANN -.-> RMERGE["review-merge"]
    RMERGE -.-> HTML["生成 llm_report.html<br/>图文复盘报告"]

    %% ── Styles ──
    style CLI fill:#1a1a2e,stroke:#16213e,color:#eee
    style SELECTION fill:#0f3460,stroke:#16213e,color:#eee
    style FACTORS fill:#16213e,stroke:#0f3460,color:#eee
```

## 数据流与跨语言契约边界

```mermaid
flowchart LR
    DB[("DuckDB file or Quack<br/>duckdb-neo, read-only")] --> SC["screening/"]
    SC --> PREP[("prepared/*.parquet<br/>+ *.context.parquet")]
    SC --> CJ["candidates JSON"]

    PREP --> PSC["PreparedSelectionCache<br/>候选作用域流式读取"]
    CJ --> CPI["单遍分组历史注入"]
    PSC --> CPI
    CPI --> HV["StockHistoryView<br/>借用零拷贝视图"]
    HV --> PIPE["FactorPipeline<br/>静态 14 Family + FactorWriter"]
    PIPE --> ENR["FactorEnricher<br/>按需 CYQ 补数"]
    ENR --> FR["FactorRow<br/>factors.json (v13)"]

    FR --> BF["BatchPreprocessor +<br/>FeatureVector"]
    BF --> MOD["RankingModel::score_batch<br/>linear_json / lightgbm_text"]
    MOD --> POST["PostRerank + EntryPolicy"]
    POST --> SORT["sort by model_score ↓"]
    SORT --> ART["ArtifactStore 原子写入<br/>ArtifactEnvelope + model_sha256"]
    ART --> RL["display.json → review-list"]

    PIPE -.->|"Family 输出描述符"| MAN["stock-select-rs factor-manifest<br/>→ ml/contracts/factor_manifest.json"]
    MAN --> PYMAN["Python FactorManifest<br/>is_allowed_numeric()"]
    FR --> PYDATA["Python CandidateFactorLoader<br/>→ RankDatasetBuilder → Training"]
    PYMAN --> PYDATA
```

## ML 回测边界

AKQuant 集成位于 Python 侧，读取 Rust `run` 生成的每日排序产物。Python 将排名转为每日批次，校验日线覆盖范围，由 AKQuant 模拟成交、记账并计算组合指标。

```mermaid
flowchart LR
    RRUN["stock-select-rs run<br/>每日 ranked.json"] --> SIG["ml/backtest/signal_bundle.py<br/>读取排序信号"]
    CONTEXT["信号日市场环境 date/env"] --> ENTRY["ml/backtest/entry_policy.py<br/>新批次许可、每日权益预算"]
    CONFIG["独立交易策略 JSON"] --> ENTRY
    ENTRY --> POLICY
    SIG --> POLICY["TopNHoldPolicy<br/>每日取 Top 3，各批持有 3 个交易日"]
    MKT["CSV / Parquet 日线行情"] --> GATEWAY["ml/backtest/akquant_gateway.py<br/>校验交易日，按批次生成订单"]
    POLICY --> GATEWAY
    GATEWAY --> AQ["AKQuant run_backtest<br/>次日开盘成交，计算费用和 T+1"]
    AQ --> REPORT["ml/backtest/report.py<br/>组合指标、净值、现金、暴露、交易归因、策略动作"]
```

AKQuant 版本为 `0.3.92`，通过 `uv sync --locked --extra backtest` 安装。MCP 的用法在正式开展回测时讨论。

`ml/tuning/backtest.py` 提供 `--objective akquant` 的训练反馈路径：固定持仓规则，逐 trial 生成滚动样本外排名，经上述组合回测后把净收益返回 Optuna。它负责切分开发/留出区间、按实际退出日隔离标签、保存逐 trial 信号与回测、在参数选定后训练并检验最终模型；Rust 侧保持每日候选与因子产出。标签评分型调参目标仍由 `ml/tuning/objectives.py` 提供。

模型只输出候选评分与排名。是否允许新批次买入（含对已持股票加仓）、每日投入多少资金、如何退出，属于独立交易策略；`EntryPolicy` 与持有策略共同控制执行，配置及逐日决策随回测报告保存，不写入 LightGBM 模型。环境既可作为模型输入影响排序，也可供交易策略控制风险，两者可分别消融。禁止新开仓不修改已有批次退出时间，连续禁开仓才可能在存量退出后空仓。

策略实验固定保存的信号、成本与回测区间，只改变独立配置；统一减仓作为对照，用于区分减少风险敞口与环境择时贡献。开仓规则通过 `backtest run --entry-policy ... --daily-context ...` 单独验证。模型调参默认固定期限退出，传入 `--exit-policy` 时切换为规则退出及对应标签。若未来训练额外的收益或风险预测器，预测值仍与最终下单规则分开版本管理。

规则退出共用 `ml/backtest/rule_exit.py` 的 `ExitState`；`exit_indicators.py` 只计算截至当日的退出指标，Python 不重建 Rust 选股特征。`ml/training/policy_labels.py` 用该状态机产生收益标签并按真实退出日隔离样本；`rule_gateway.py` 用实际成交批次和相同状态生成卖单。这样修改退出条件只需调整一个判断入口。目标元数据随模型导出，执行规则仍由交易策略独立持有；Rust 无需改动。

```mermaid
flowchart LR
    M[历史日线] --> I[退出指标]
    I --> S[ExitState 共享退出判断]
    S --> L[policy_labels 逐样本收益与实际退出日]
    L --> T[LightGBM 排序训练与实际退出日隔离]
    T --> R[每日候选排名]
    R --> G[rule_gateway 实际成交批次]
    S --> G
    G --> A[AKQuant 次日开盘买入与当日收盘卖出]
    A --> O[开发期 OOF 组合净收益]
    O --> P[Optuna 参数选择]
    P --> T
```


## 源码职责与目录整理

当前保留 `strategies/b2.rs` 和 `strategies/scm_pbm.rs`；后者共享 MA25 形态计算，分别输出 SCM、PBM。删除旧策略模块及专用字段，避免在共享流程中继续维护无效分支。

```mermaid
flowchart LR
    MAIN["main.rs<br/>命令与流程编排"] --> SCREEN["screening/<br/>数据准备 · local_enrichment · 股票池"]
    SCREEN --> SOURCE["db/<br/>client · sql · mapper · preflight · repository"]
    SCREEN --> CACHE["cache.rs<br/>Parquet 缓存 · PreparedSelectionCache 流式读取"]
    SCREEN --> STRATEGY["strategies/<br/>B2 · SCM/PBM"]
    SCREEN --> ENV["environment/<br/>环境评估 · market_regime · sentiment_cycle"]
    MAIN --> RUN["engine/run.rs<br/>排序与产物流程"]
    RUN --> CAND["engine/candidates.rs<br/>通用候选解析与因子适配"]
    RUN --> INFER["engine/inference.rs<br/>ModelRegistry · RankingModel (linear_json / lightgbm_text)"]
    RUN --> METHOD["methods/<br/>MethodSpec · PostRerankPolicy · FactorEnricher"]
    RUN --> ART["engine/artifacts.rs<br/>ArtifactEnvelope · ArtifactStore"]
    MAIN --> PRES["charts/ · review/<br/>图表渲染 · HTML/表格展示"]
    CAND --> FACTOR["factors/<br/>pipeline · profile · family · writer · history · manifest"]
    FACTOR -.-> PY["ml/contracts/factor_manifest.py<br/>Python 单一真源消费"]
```
本轮已完成 `src/db/`（拆为 `client`/`sql`/`mapper`/`preflight`/`repository`）与 `src/factors/`（拆为 `pipeline`/`profile`/`family`/`writer`/`history`/`manifest`）的对象化整理；三种策略共用的候选适配位于 `engine/candidates.rs`（`CandidateFactorProvider`），产物信封与原子写归入 `engine/artifacts.rs`，B2 专属筹码调整留在 `engine/b2.rs`。

后续按变更需要整理（不按行数机械拆分）：

1. `main.rs` 同时包含参数定义与命令编排；仅在新增命令簇或测试边界需要时再拆入 `cli/`，保持库入口不变。
2. `cache.rs` 的 Parquet 编解码可在增加新缓存类型时放入私有子模块；`factors/registry.rs` 可在增加新因子族时拆出数据库字段映射。
3. 完整数据路径优化基线与局部优化结论见 [单日数据路径性能基准报告](benchmarks/2026-12-07-single-day-data-path-benchmark.md)。

## 当前产物契约

- prepared 缓存使用 Parquet schema 21，显式声明共享消费者和计算版本；缺失或版本不符时重建。
- 候选输入必须包含 `method`、`pick_date`、`candidates`，策略和日期必须与请求一致；不接受裸数组或 `rows` 候选结构。
- 因子产物使用 `rust-factor-library-v13`；`cyq_perf` 与 `cyq_chips` 是独立来源，分别按交易日或候选股票缓存并在 EOD 因子导出中 enrichment。`cyq_chips` 将逐价位分布聚合为集中度、支撑/套牢盘、主峰距离和离散度 5 个数值。模型 run 按 metadata 决定是否需要 CYQ；盘中和 Python 训练不请求 CYQ。缺数、部分覆盖和请求失败写入对应行诊断并输出汇总警告。
- SCM/PBM 的共用语义因子统一为 `ma25_*`，不读取旧前缀。
- 模型元数据必须明确声明类别编码；归档只读取 `models/archive/<method>/<version>/`。旧数据集、候选、因子和模型应按当前流程重新生成。
- **方法策略与模型/产物边界**：`MethodSpec` 统一声明 `post_rerank`（仅 B2 启用 `B2CyqPostRerankPolicy`）与 `entry_policy_default`（SCM 默认在未校准时标注观察，B2/PBM 仅在模型元数据绑定 `score_entry_policy` 时启用，优先级为 CLI 显式模型路径覆盖 > 模型元数据绑定 > 方法默认行为）。`ModelRegistry` 仅分发 `lightgbm_text` 与 `linear_json`，兼容旧版缺省或 `null` 的 `model_format`/`model_file`/`preprocess` 字段，且在加载期从同一份内存字节计算 `model_sha256`（路由模型同步记录 `routing_manifest_sha256`、逐分支 `routed_model_sha256` 与确定性组合 `model_sha256`）。Selection 产物经 `ArtifactStore` 原子写入（含 `schema_version`、`factor_library_version`、`prepared_schema_version` 与模型溯源哈希），读取路径兼容旧版无信封产物并强制拒绝超上限或非法类型的 `schema_version`。

### 因子与补数器注册约束

- **因子 Family 编译期静态组合**：全部 `FactorFamily` 通过 [family.rs](../src/factors/family.rs) 的静态目录 `ALL_FACTOR_FAMILIES` 声明（当前 15 个），方法到 Family 的映射由 [profile.rs](../src/factors/profile.rs) 的 `FactorProfile::history_families()` 显式组装（各方法均按稳定顺序执行 14 个 Family，末尾固定为 `db_extras -> stk_factor_pro -> schema_alias`）。不引入全局可变注册表、导入副作用注册或运行时插件机制。
- **Enricher 静态注册、按需求动态执行**：`FactorEnricher` 通过 [methods/mod.rs](../src/methods/mod.rs) 的 `registered_enrichers()` 静态登记，固定执行顺序为 `cyq_perf -> cyq_chips`。运行期按模型元数据特征需求与 `MethodSpec::post_rerank` 的 `required_factors()` 合并触发；每个补数器声明唯一 `id()` 与互斥 `output_features()`，任意特征匹配无歧义。
- **显式覆盖与补数合并边界**：静态 Family 写入由 [writer.rs](../src/factors/writer.rs) 的 `FactorWriter` 在开发/测试构建默认开启严格重名检查，仅批准 4 类显式规则：`earlier -> ma25_semantic` 12 键训练口径 `Replace`、`db_extras -> stk_factor_pro` 72 列当日快照 `Replace`、`db_extras` 公开数据库字段兼容 `Replace`（排除 `_` 私有键），以及 `db_extras / ma25_semantic -> schema_alias` 保留既有值（`KeepExisting`）。后置补数器输出统一通过 `FactorWriter::merge_enricher_factors` 合并，仅允许覆盖行内已有的同名声明字段，严格模式下拒绝写入未声明字段。

## 因子计算与 Polars

当前因子热路径是 Rust `StockHistoryView` 借用视图、数值循环、MACD 状态机、CZSC 结构及按股票的历史窗口计算；数据加载和批量关联由 DuckDB 承担，缓存读取在 `run_selection` 侧通过 `PreparedSelectionCache` 候选作用域流式 Parquet 投影实现。2026-12-07 真实全市场单日基准已验证：候选作用域流式读取与借用零拷贝已将独立 `run_selection` 降至 `0.72–1.14 s`、峰值内存降至 `281–336 MiB`，因子计算仅占 `4–33 ms`；主耗时已不在 Rust 内存计算侧。因此保持当前 Rust + Arrow/Parquet 路线，不引入 Polars 依赖。
