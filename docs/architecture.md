# stock-select CLI 架构

## 总览

`stock-select-rs` 是一个 Rust CLI 工具，专注于 A 股量化选股筛选、因子计算与模型排序。核心流程是 **screen → factor → rank → display**，生产排序由 `ModelRegistry` 按 `model_format` 分发 **`linear_json`**（短窗滚动线性排序）与 **`lightgbm_text`**（LightGBM 排序）两种模型格式并执行批量推理，并对外发布只读选股产物契约（`schema_version = 2`）；视觉画图与多模态复盘由独立的只读下游工作台（`stock-review`）承接。

```mermaid
flowchart LR
    A["screen<br/>(候选池)"] --> B["factor<br/>(因子)"]
    B --> C["rank<br/>(排序)"]
    C --> D["display<br/>(展示)"]
    B -.-> E["factor artifact<br/>runtime/factors/ + runs/"]
    D -.-> F["select/ (&lt; 50 KB)<br/>run.json 清单 · display.json"]
```

## 二进制

```text
binary: stock-select-rs
source: src/main.rs
```

编译后安装在 `~/.cargo/bin/stock-select-rs`。

## 子命令

### 用户主命令（`--help` 可见）

| 命令 | 功能 |
|------|------|
| `screen` | 筛选候选股，可选导出因子与写 prepared cache |
| `run` | 完整流水线：screen → 环境评估 → selection（因子/补数/推理/门控）→ 整批原子发布 → 可选更新 `record.csv` |
| `show` | 查看排序榜单（5 列，含环境/情绪/门控摘要与开仓状态；缺 `display.json` 或 `--recompute` 时先自动路由到 `run` 再展示） |

### 内部隐藏子命令（`#[command(hide = true)]`，仅供 Python 侧与契约测试调用）

| 命令 | 调用方与用途 |
|------|------|
| `db-query` | `ml/core/db.py` 只读 SQL 桥接 |
| `model-predict` | `ml/model_ops/parity.py` 跨语言模型推理一致性校验 |
| `factor-manifest` | 导出 Rust 单一真源 `FactorManifest` JSON（与 `ml/contracts/factor_manifest.json` 对齐） |
| `market-regime` | `ml/dataset/builder.py` 批量拉取历史市场环境分与情绪周期 |
| `completions` | shell 补全脚本生成 |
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
```

完整流水线：
1. **auto-screen** — 内部调用 screen（`export_factors: false`，默认写 prepared cache 供同日多方法复用；可通过 `--write-prepared-cache` / `--no-write-prepared-cache` 或 `STOCK_SELECT_WRITE_PREPARED_CACHE` 配置，与 `--recompute` 无关）
2. **环境评分** — 用上证指数/国证 2000 评估市场状态（weak / neutral / strong）
3. **selection**：
   - 加载候选 → 直接使用 prepared context 计算因子（仅在部分命中回退分支内按需内存注入 prepared history）→ 按需 CYQ 补数 → 原子写 `factors/` 主文件及 `run_id` 隔离快照 → 模型推理 → 排序与开仓门控 → 原子写出全部数据产物 → **最后一步原子提交 `run.json` 批次清单**并清理过期快照
4. **record（可选）** — 传 `--record` 或配置 `STOCK_SELECT_RECORD_METHODS` 时更新 `runtime/record.csv`

输出到 `runtime/select/<artifact_key>.<method>/`（`schema_version = 2`，单日体积 `< 50 KB`）：
- `run.json` — 末步原子发布的整批清单（含 `run_id`、`provenance`、`factors_source`、`artifacts` 各文件相对路径与 `sha256`）
- `candidates.json` — 剥离重型历史 K 线数组后的精简候选列表
- `ranked.json` — 排序结果
- `display.json` — 展示行（含 `model_rank`、`model_score`、`raw_model_score`、`entry_assessment` 及盘中 `today_bar`）
- `feature_vectors.json` — 特征向量诊断（空候选日自动删除且在清单中声明为 `null`）

### show

```bash
stock-select-rs show --method scm --pick-date 2026-06-05 --limit 20
```

榜单查看入口：优先读取已有 `display.json` 与 `run.json` 展示；若 `display.json` 不存在或传入 `--recompute`，自动路由到 `run` 流水线补跑选股排序（进度日志输出到 stderr，stdout 保持纯净榜单）再展示。默认在终端显示按中文显示宽度对齐的 5 列表格；管道和重定向时输出 5 列 TSV，也可用 `--format table|tsv` 显式指定。第五列显示开仓状态与原始分数（无开仓评估时显示原分/归一分或模型评分）：

```text
排名  代码       名称      行业  开仓 / 原分
   1  000001.SZ  平安银行  银行  观察 | +0.228483
```

- `排名` — 模型排序位置（1-based）
- `开仓 / 原分` — 开仓评估及原始模型分；未配置开仓评估时显示 `原分 / 归一` 或模型评分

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
| `STOCK_SELECT_WRITE_PREPARED_CACHE` | 是否默认持久化 prepared cache（`true`/`false`/`1`/`0`）；未设置时 `screen` 默认 `false`、`run` 默认 `true`，可被 `--write-prepared-cache` / `--no-write-prepared-cache` 覆盖，与 `--recompute` 无关 |
| `STOCK_SELECT_RECORD_LIMIT` | 每次 `update_run_record` 最多写入排名前 N 条，默认 30 |
| `STOCK_SELECT_BIN` | 二进制路径（用于脚本） |

## Runtime 目录布局

```mermaid
flowchart TD
    ROOT["runtime/"] --> CAND["candidates/&lt;key&gt;.&lt;method&gt;.json"]
    ROOT --> FACT["factors/&lt;key&gt;.&lt;method&gt;/<br/>factors.json · manifest.json · runs/&lt;run_id&gt;.factors.json"]
    ROOT --> SELECT["select/&lt;key&gt;.&lt;method&gt;/ (&lt; 50 KB, schema v2)<br/>run.json · candidates.json · ranked.json<br/>display.json · feature_vectors.json"]
    ROOT --> MODELS["models/b2 · scm · pbm/<br/>weights.json 或 model.txt · model_metadata.json<br/>（可选 model_routing.json）"]
    MODELS --> ARCHIVE["models/archive/&lt;method&gt;/&lt;version&gt;/"]
    ROOT --> PREP["prepared/（内部缓存）<br/>&lt;date&gt;.parquet · &lt;date&gt;.context.parquet · &lt;date&gt;.meta.json<br/>Parquet schema 21"]
    ROOT --> ENV["environment/daily/"]
```

# 运行时架构全图

```mermaid
flowchart TD
    subgraph CLI["CLI Entry (src/main.rs)"]
        CMD["Commands"]
        CMD --> SCREEN["screen"]
        CMD --> RUN["run<br/>(全流水线)"]
        CMD --> SHOW["show<br/>(5 列榜单，缺缓存路由至 run)"]
        CMD -. "hidden internal" .-> INT["db-query · model-predict<br/>factor-manifest · market-regime"]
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
    IND --> PREP["write_prepared_cache()<br/>按 CLI / STOCK_SELECT_WRITE_PREPARED_CACHE 配置写入（与 --recompute 无关）<br/>Parquet schema 21 → runtime/prepared/*.parquet"]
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

        ENRICH --> WRFACT["FactorArtifactWriter 原子写出<br/>factors.json + runs/{run_id}.factors.json"]
        WRFACT --> RANK["score_batch() 批量推理<br/>+ BatchPreprocessor (day_zscore/day_rank)"]
        RANK --> POST["MethodSpec::post_rerank<br/>（仅 B2 启用 CYQ 后置调整）"]
        POST --> SORT["sort by model_score ↓ → assign model_rank"]
        SORT --> ENTRY["EntryPolicy / score_entry_policy<br/>（基于 model_rank、model_score 与市场状态）<br/>CLI 覆盖 &gt; metadata 绑定 &gt; MethodSpec 默认"]
        ENTRY --> DROW["display_rows()<br/>merge name/industry + 盘中 today_bar"]
    end

    DROW --> WART["ArtifactStore 整批原子发布 → runtime/select/{key}.{method}/<br/>先写 candidates / ranked / display / feature_vectors<br/>末步原子提交 run.json（schema v2 + run_id + sha256）"]

    WART --> RECORD["可选 update_run_record() → record.csv"]
    WART -. "只读选股契约 v2（严禁回写）" .-> DOWNSTREAM["stock-select-rs show<br/>或独立下游 stock-review"]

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
    SORT --> ART["ArtifactStore 原子发布 (schema v2)<br/>run_id 清单 + sha256 + model_sha256"]
    ART --> SHOW["display.json → show (5 列只读)"]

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
    RUN --> ART["engine/artifacts.rs<br/>ArtifactEnvelope (v2) · ArtifactStore · 整批一致性校验"]
    MAIN --> PRES["display/<br/>SelectionTableFormatter · 5 列只读榜单"]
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
- **只读选股产物契约 v2（`SELECTION_ARTIFACT_SCHEMA_VERSION = 2`）**：每次 `run` 生成全局唯一 `run_id`，将因子同时原子写入 `factors/<key>.<method>/factors.json` 与 `factors/<key>.<method>/runs/<run_id>.factors.json`，剥离 `select/*/candidates.json` 中的 243 天历史数组且不再双写 `select/*/factors.json`（单日 `select/<key>.<method>/` 体积 `< 50 KB`），空候选或无模型重跑自动清理陈旧 `feature_vectors.json`，最后一步原子发布 `run.json` 作为整批清单（记录 `factors_source` 与各产物 `sha256`）并清理过期历史快照；盘中 `display.json` 每行绑定选股时点实时快照 `today_bar`（`price_basis = "raw_live_asof_pick_date"`）。读取路径向后兼容旧版无信封与 v1（含已退役 `llm_*` 字段）产物，并强制拒绝超上限（`> 2`）或非法类型的 `schema_version`。
- **方法策略与模型/产物边界**：`MethodSpec` 统一声明 `post_rerank`（仅 B2 启用 `B2CyqPostRerankPolicy`）与 `entry_policy_default`（SCM 默认在未校准时标注观察，B2/PBM 仅在模型元数据绑定 `score_entry_policy` 时启用，优先级为 CLI 显式模型路径覆盖 > 模型元数据绑定 > 方法默认行为）。`ModelRegistry` 仅分发 `lightgbm_text` 与 `linear_json`，兼容旧版缺省或 `null` 的 `model_format`/`model_file`/`preprocess` 字段，且在加载期从同一份内存字节计算 `model_sha256`（路由模型同步记录 `routing_manifest_sha256`、逐分支 `routed_model_sha256` 与确定性组合 `model_sha256`）。

### 因子与补数器注册约束

- **因子 Family 编译期静态组合**：全部 `FactorFamily` 通过 [family.rs](../src/factors/family.rs) 的静态目录 `ALL_FACTOR_FAMILIES` 声明（当前 15 个），方法到 Family 的映射由 [profile.rs](../src/factors/profile.rs) 的 `FactorProfile::history_families()` 显式组装（各方法均按稳定顺序执行 14 个 Family，末尾固定为 `db_extras -> stk_factor_pro -> schema_alias`）。不引入全局可变注册表、导入副作用注册或运行时插件机制。
- **Enricher 静态注册、按需求动态执行**：`FactorEnricher` 通过 [methods/mod.rs](../src/methods/mod.rs) 的 `registered_enrichers()` 静态登记，固定执行顺序为 `cyq_perf -> cyq_chips`。运行期按模型元数据特征需求与 `MethodSpec::post_rerank` 的 `required_factors()` 合并触发；每个补数器声明唯一 `id()` 与互斥 `output_features()`，任意特征匹配无歧义。
- **显式覆盖与补数合并边界**：静态 Family 写入由 [writer.rs](../src/factors/writer.rs) 的 `FactorWriter` 在开发/测试构建默认开启严格重名检查，仅批准 4 类显式规则：`earlier -> ma25_semantic` 12 键训练口径 `Replace`、`db_extras -> stk_factor_pro` 72 列当日快照 `Replace`、`db_extras` 公开数据库字段兼容 `Replace`（排除 `_` 私有键），以及 `db_extras / ma25_semantic -> schema_alias` 保留既有值（`KeepExisting`）。后置补数器输出统一通过 `FactorWriter::merge_enricher_factors` 合并，仅允许覆盖行内已有的同名声明字段，严格模式下拒绝写入未声明字段。

## 因子计算与 Polars

当前因子热路径是 Rust `StockHistoryView` 借用视图、数值循环、MACD 状态机、CZSC 结构及按股票的历史窗口计算；数据加载和批量关联由 DuckDB 承担，缓存读取在 `run_selection` 侧通过 `PreparedSelectionCache` 候选作用域流式 Parquet 投影实现。2026-12-07 真实全市场单日基准已验证：候选作用域流式读取与借用零拷贝已将独立 `run_selection` 降至 `0.72–1.14 s`、峰值内存降至 `281–336 MiB`，因子计算仅占 `4–33 ms`；主耗时已不在 Rust 内存计算侧。因此保持当前 Rust + Arrow/Parquet 路线，不引入 Polars 依赖。
