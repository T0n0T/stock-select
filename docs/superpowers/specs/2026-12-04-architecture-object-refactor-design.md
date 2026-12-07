# 架构对象化重构设计方案

日期：2026-12-04  
状态：历史设计稿（已归档，不再作为当前待办清单）

> **历史方案提示（2026-12-07 阶段七核对）**：本文记录的是 2026-12-04 审查时点的现状与构想。截至 2026-12-07，下文提及的多项问题均已落地或调整，**请勿将下文当作当前代码状态或待办任务**：
> - `src/db.rs`（4,116 行）已不存在，数据库访问已拆为 `src/db/{client,sql,mapper,preflight,repository}.rs`；
> - 上下文动态列丢失与 `stream_prepared_cache_factor_keys()` 漏列两处 Bug 均已修复，且 Python 选列已统一收口至 `FactorManifest.is_allowed_numeric()`；
> - 生产模型已支持 `lightgbm_text` 与 `linear_json` 双格式批量推理（`ModelRegistry` + `RankingModel::score_batch` + 加载期 `model_sha256` 溯源），不再仅限 LightGBM；
> - `quartile_labels` 已版本化为 `--label-scheme`（默认 `legacy_35_65_95`，可选 `equal_quartile_v1`），阶段七已正式决定保持默认兼容历史并显式切换；
> - 完整落地基线、七阶段验收记录与后续边界以 [Python 与 Rust 架构改进计划](../plans/2026-12-06-python-rust-architecture-improvement-plan.md) 及 [architecture.md](../../architecture.md) 为准。

## 背景

当前 `stock-select` 已形成清晰的“Rust 生产路径 + Python 研究路径”双运行时架构，在时间隔离、产物版本化和模型/策略解耦方面基础扎实。但随着因子数增长到 2,500+、支持多周期 CZSC 与三种方法（`b2` / `scm` / `pbm`），核心代码出现明显的结构性债：

1. **`src/db.rs`（4,116 行）职责过载**：连接/Quack 鉴权、巨型 SQL 常量、行解码、上下文因子策略混杂；CZSC 日/周/月 SELECT 近似复制三份。
2. **`src/factors/registry.rs`（2,172 行，正文 1,148 行）承担 7 类职责**：序列预处理（每票 15 个临时 `Vec`）、因子编排、42 对线性扫描别名、硬编码 CZSC 诊断、横截面市场聚合、4 个手写 `Serialize` 实现、以及与 `src/engine/candidates.rs` 重复的拼装逻辑。
3. **跨语言因子契约双维护**：`FACTOR_LIBRARY_VERSION` 在 `src/factors/registry.rs` 和 `ml/dataset/rank_dataset.py` 各写一份；Python 手写 300+ 行列清单；缺少固定日期下 Rust `factors.json` 与 Python dataset 的逐字段数值对比测试。
4. **`src/main.rs`（1,994 行）混杂入口与展示层**：CLI 参数、命令编排、`uv` 图表子进程、HTML 报告渲染、终端表格格式化全部在二进制入口。
5. **方法差异与空转抽象散落**：`src/engine/capability.rs` 对所有 method 全返回 `true`；`run.rs` 硬编码 `method == Method::B2`（CYQ 与后置扣分）和 `method == Method::Scm`（开仓策略）；`screening.rs` 存在忽略 `_macd_state_loader` 的死参 wrapper 与 `db_native_source: bool`。
6. **主产物缺溯源与标签口径偏差**：`run.json` / `ranked.json` / `display.json` 缺少通用 `schema_version`、`factor_library_version` 和 `model_sha256`；`ml/dataset/rank_dataset.py` 的 `quartile_labels` 实际产出 7/6/6/1 非四分位分布。
7. **行情对象三层拷贝与重复聚合**：`MarketRow` → `PreparedRow` → `FactorInputRow` 逐行重建并克隆 `db_factors`；`weekly_asof_closes` 在 `src/strategies/mod.rs` 与 `src/factors/ma.rs` 各实现一遍。
8. **训练与推理强绑定 LightGBM + Optuna**：Rust 推理层 `LightGbmRuntimeModel::predict` 为单行接口且路径写死 `model.txt`，无法承接横截面标准化/中性化、线性正则模型或滚动 IC 加权；Python 滚动验证与 `ml/model_ops/` 与 LightGBM 产物形态紧耦合。
9. **已暴露的两处契约脱节真 Bug**（见 `docs/pbm-plan-a-modeling-and-refactor.md`）：
   - `ml/training/features.py:342-360` 的 `load_feature_manifest_with_levels` 仅校验静态 `raw_numeric_columns_for_method(method)`，未放行 `is_index_context_factor_column`，导致自定义 `--feature-manifest` 静默丢弃全部 `market_index_*` / `sw_l2_*` 列；
   - `src/screening.rs:373-388` 的 `stream_prepared_cache_factor_keys()` 手动拼接 5 处列名列表，漏掉了数据库申万二级加权因子列，导致 `run --recompute` 流式写 Parquet 缓存报错。

## 目标

1. 以清晰的对象边界收口游离函数与散落的 `match method` 分支，降低新增因子与维护数据源的变更放大。
2. 建立 **Rust 为单一真源** 的因子契约（`FactorManifest`），消除 Rust/Python 列清单与版本号双维护，并补齐跨语言数值 golden test。
3. 把 `src/factors/registry.rs`、`src/db.rs`、`src/main.rs` 和 `ml/dataset/rank_dataset.py` 按职责拆解为高内聚、可单测的对象模块。
4. 为 `run.json` / `ranked.json` / `display.json` 补齐版本与来源元数据，保证回测与复盘可追溯。
5. 保持现有 CLI 命令、参数和运行时目录布局兼容，分阶段小步 TDD 落地，不阻断日常 EOD 运行与模型训练。
6. 在不引入重型框架的前提下切出训练与推理的算法解耦接缝（批量 `RankingModel::score_batch`、`model_format` 分发、`RankModelAdapter`），使后续可在相同窗口、标签与回测口径下平滑替换 LightGBM + Optuna。

## 非目标

1. 不按文件行数机械拆分模块，不制造无意义的纯转发文件。
2. 本轮不引入 Polars 替换 Rust 因子热路径（需先做阶段耗时与峰值内存剖析再决定）。
3. 不重写 `ml/backtest/`（现有 `ExitState`、`EntryPolicy`、`ScoreEntryGate` 对象化已较清晰）。
4. 不改变现有已发布模型的权重、特征顺序与推理口径；不自动触发模型重训或发布。
5. `Cargo.toml` 中 `stock-cache` 路径依赖（仅用于 `TushareHttpClient`）作为独立小任务处理，不绑定本轮主线阶段。

## 总体对象架构

```mermaid
flowchart TD
    CLI["cli/ (参数解析与分发)"] --> CTX["AppContext + RuntimeLayout + RunScope"]
    CTX --> SPEC["MethodSpec (方法注册表)"]
    CTX --> REPO["MarketRepository (MarketDataSource)"]
    CTX --> STORE["ArtifactStore (ArtifactEnvelope)"]

    REPO --> HIST["StockHistoryView&lt;'a&gt;<br/>(只读视图 + OnceCell 派生序列)"]
    SPEC --> STRAT["ScreeningStrategy trait<br/>(B2 / SCM / PBM)"]
    SPEC --> PIPE["FactorPipeline + FactorProfile"]
    SPEC --> POST["PostRerankPolicy / EntryPolicy"]

    PIPE --> FAM["FactorFamily trait[]<br/>(计算 + 描述符 + 诊断)"]
    HIST --> STRAT
    HIST --> FAM
    FAM --> WRITER["FactorWriter<br/>(唯一键约束 + O(log N) 别名)"]
    FAM --> MANIFEST["FactorManifest JSON<br/>(单一真源)"]

    POST --> ENRICH["FactorEnricher trait[]<br/>(按需求驱动拉取 CYQ)"]
    STORE --> ENRICH
    PIPE --> MODEL["ModelRegistry → RankingModel<br/>(score_batch 批量打分)"]
    MODEL --> POST

    MANIFEST -.-> PY["Python ml/<br/>(factor_manifest / DatasetBuilder / LabelBuilder)"]
    STORE -.-> PY
    PY --> ADAPTER["RankModelAdapter Protocol<br/>(LightGBM / Linear / ICIR / CatBoost)"]
    STORE --> PRES["charts/ &amp; review/<br/>(ChartRenderer / HtmlRenderer / TableFormatter)"]
```

## 核心抽象对象设计

### 1. `AppContext`、`RuntimeLayout` 与 `RunScope`

收口 `src/config.rs` 重复读取 `.env` 与各处零散路径拼接。

- `AppContext`：启动时一次解析 `CLI > env > .env`，不可变持有 `RuntimeLayout`、`DuckDbConfig`、`TushareConfig`、`DbCheckPolicy`。
- `RuntimeLayout`：集中管理 `candidates/`、`factors/`、`select/`、`prepared/`、`charts/`、`models/`、`environment/` 路径规则。
- `RunScope { method, pick_date, intraday, artifact_key }`：所有子命令共享的不可变运行上下文。
- **不变量**：进程生命周期内不二次读 `.env`；运行时路径规则只在一处定义。

### 2. `MethodSpec` 与需求驱动 `FactorEnricher`

替代空转的 `src/engine/capability.rs` 以及散落在 `screening.rs`、`engine/run.rs` 的 `if method == Method::...`。

```rust
pub struct MethodSpec {
    pub method: Method,
    pub pool_filter: fn(&PreparedRow) -> bool,
    pub strategy: &'static dyn ScreeningStrategy,
    pub factor_profile: &'static FactorProfile,
    pub post_rerank: Option<&'static dyn PostRerankPolicy>,
}

pub trait PostRerankPolicy: Sync {
    fn id(&self) -> &'static str;
    fn required_factors(&self) -> &'static [&'static str];
    fn adjust(&self, normalized_score: f64, row: &FactorRow) -> f64;
}

pub trait FactorEnricher: Sync {
    fn id(&self) -> &'static str;
    fn matches_feature(&self, name: &str) -> bool;
    fn enrich(&self, ctx: &EnrichContext, rows: &mut [FactorRow]) -> EnrichReport;
}
```

关键约束：
- **`MethodSpec` 不持有 `cyq_policy`**。外部补数统一由下游需求驱动：`required = model.feature_names ∪ post_rerank.required_factors() ∪ entry_policy.required_factors()`；EOD `run` 只要 `required` 命中某 `FactorEnricher::matches_feature` 即执行，`intraday` 跳过；EOD `screen --export-factors` 全量执行已注册 `FactorEnricher`。
- `ScoreEntryPolicy` 不再硬编码 `method == Method::Scm`，改为“模型 metadata 声明了 `score_entry_policy` 即启用”；同时扩展开仓评估输入为 `EntryContext { pick_date, candidate_count, environment_state, intraday }`，使“单票横截面排序”与“日度广度/环境开仓门控”在接口层彻底分离（避免去 Beta 模型原分被错误当成跨日绝对门槛）。
- 删除 `capability.rs`；模型可用性直接由 `ModelRegistry::resolve(method, mode)` 校验 `model_state.json` 与模型文件。

### 3. `StockHistoryView<'a>`

替代 `FactorInputRow` 逐行深拷贝与重复的周/月 K 聚合。

```rust
pub struct StockHistoryView<'a> {
    rows: HistorySlice<'a>, // Borrowed(&'a [&'a PreparedRow]) | Owned(&'a [FactorInputRow])
    close: OnceCell<Vec<f64>>,
    ma25: OnceCell<Vec<Option<f64>>>,
    ma60: OnceCell<Vec<Option<f64>>>,
    zx: OnceCell<(Vec<Option<f64>>, Vec<Option<f64>>)>,
    macd: OnceCell<MacdSeries>,
    weekly_closes: OnceCell<Vec<f64>>,
    monthly_closes: OnceCell<Vec<f64>>,
}
```

- `ScreeningStrategy` 与 `FactorFamily` 共用 `&StockHistoryView`，彻底合并 `src/strategies/mod.rs` 与 `src/factors/ma.rs` 的 `weekly_asof_closes`。
- `run_selection` 存在 `PreparedDataset` 时直接借用构造视图，不再先把历史序列化为 JSON 塞回 `SelectionCandidate.raw_payload`。

### 4. 因子子系统：`FactorFamily` + `FactorWriter` + `FactorPipeline` + `FactorManifest`

解体 `src/factors/registry.rs` 为 7 个职责清晰的模块：

```mermaid
flowchart LR
    subgraph factors["src/factors/"]
        PIPE["pipeline.rs<br/>FactorPipeline"]
        HIST["history.rs<br/>StockHistoryView"]
        WR["writer.rs<br/>FactorWriter"]
        FAM["family.rs<br/>FactorFamily + Descriptor"]
        PROF["profile.rs<br/>FactorProfile"]
        MKT["market_state.rs<br/>MarketStateByDateAccumulator"]
        ART["artifact.rs<br/>FactorArtifactWriter"]
        IMPL["ma / macd / czsc / volume /<br/>candlestick / stk_factor_pro / ..."]
    end

    PIPE --> HIST
    PIPE --> PROF
    PROF --> FAM
    IMPL -.impl.-> FAM
    FAM --> WR
    PIPE --> MKT
    PIPE --> ART
```

核心接口：

```rust
pub enum FactorDescriptor {
    Static { name: &'static str, kind: FactorKind, scope: FactorScope },
    PrefixPattern { prefix: &'static str, kind: FactorKind, scope: FactorScope },
}

pub trait FactorFamily: Sync {
    fn id(&self) -> &'static str;
    fn descriptors(&self) -> &'static [FactorDescriptor] { &[] }
    fn compute(&self, history: &StockHistoryView<'_>, ctx: &FactorContext<'_>, out: &mut FactorWriter);
}

pub struct FactorWriter {
    values: BTreeMap<Cow<'static, str>, FactorValue>,
    diagnostics: BTreeMap<String, serde_json::Value>,
    strict_unique: bool,
}
```

设计约束：
- **唯一键保护**：`FactorWriter` 主存改为 `BTreeMap<Cow<'static, str>, FactorValue>`，普通写入遇到重名 key 在 debug/test 下直接失败，消除静默覆盖；`alias(target, source)` 为 $O(\log N)$ 查找。
- **诊断归位**：CZSC 快照诊断移回 `CzscFamily::compute`，不再侵入编排层。
- **唯一编排入口**：`prepared_cache` 路径与 `candidate_payload` 路径都经由 `FactorPipeline::compute_row`，统一基础字段写入、`excluded_keys`（原 `REVIEW_ONLY_FACTOR_KEYS`）过滤与诊断记录。
- **序列化瘦身**：`artifact.rs` 用 `#[derive(Serialize)]` 并按字母序声明结构体字段，移除 4 个手写 `Serialize` impl。
- **单一契约真源**：`FactorPipeline::manifest()` 输出 `FactorManifest`（含 `factor_library_version`、各方法静态列清单与动态前缀模式），通过子命令 `stock-select-rs factor-manifest` 或构建期产物供 Python 消费。

### 5. `MarketRepository` 与 `MarketDataSource` trait

将 `src/db.rs`（4,116 行）拆为 4 个私有子模块，对外保持精简接口：

- `db/client.rs`：`DuckDbClient`（本地只读 DuckDB、Quack 鉴权/TLS、参数内联）。
- `db/sql.rs`：`StockCacheQueryBuilder`（按周期参数生成日/周/月 CZSC SELECT，消除 3 份重复 SQL；集中维护表名与 `calc_version`）。
- `db/mapper.rs`：`StockCacheMapper` + `ContextFactorPolicy`。
- `db/repository.rs`：`MarketRepository` 实现 `trait MarketDataSource`（支持流式与批量读取、指数历史、证券信息）。

`src/screening.rs` 收敛为 `ScreeningPipeline<S: MarketDataSource>`，删除 5 个重叠 wrapper 中被忽略的 `_macd_state_loader` 死参和 `db_native_source: bool`。

### 6. `ArtifactStore`、`ArtifactEnvelope<T>` 与展示层独立

- `ArtifactEnvelope<T>` 为 `run.json` / `candidates.json` / `factors.json` / `ranked.json` / `display.json` 统一补充：
  - `schema_version: u32`
  - `method`、`artifact_key`
  - `provenance: ArtifactProvenance { factor_library_version, prepared_schema_version, model_sha256 }`
- `ArtifactStore` 封装原子写（`.tmp` + `rename`）与版本校验读取。
- `src/main.rs` 收敛至仅负责 `Cli::parse()` 与子命令分发，展示与外部进程逻辑迁入库模块以支持单元测试：
  - `src/charts/renderer.rs`：`ChartRenderer`（payload 切分、`uv` 调用与清理）
  - `src/review/html.rs`：`ReviewHtmlRenderer`
  - `src/review/table.rs`：`ReviewTableFormatter`


### 7. 模型层上下解耦：批量推理接口与可替换学习器

A 股快轮动叠加候选池小样本、高维共线性因子，后续可能切换到“聚类降维 + 横截面正则线性模型（Ridge/ElasticNet/Huber）”“滚动 RankIC/ICIR 加权”“浅层对称树（CatBoost）/ 去 Optuna 固定保守树”或“按市场状态路由的轻量模型”。本次重构只切 3 道极薄接缝，不造重型通用 ML 框架：

1. **Rust 推理层改为批量 `RankingModel::score_batch`**（替代单行 `LightGbmRuntimeModel::predict`）：
   ```rust
   pub struct ScoredRow {
       pub code: String,
       pub raw_score: f64,
       pub feature_vector: Option<Vec<f64>>,
   }

   pub trait RankingModel: Send + Sync {
       fn model_format(&self) -> &'static str;
       fn required_features(&self) -> &[String];
       /// 批量输入当日全部候选，允许模型内部做横截面 Rank/Z-score 标准化或行业中性化
       fn score_batch(&self, rows: &[FactorRow]) -> anyhow::Result<Vec<ScoredRow>>;
   }
   ```
   - 排序主链路拆为清晰的 3 段：`RankingModel::score_batch()` → `PostRerankPolicy`（可选）→ `EntryPolicy / ScoreEntryGate`。
   - `LightGbmModel` 作为首个 `impl RankingModel`；后续加 `LinearRankModel`（纯 Rust JSON 权重，零外部依赖）或 `OnnxRankModel` 时，`engine/run.rs` 零改动。

2. **`model_metadata.json` 增加格式分发字段**（缺省时向后兼容现有 `lightgbm_text` + `model.txt`）：
   ```json
   {
     "model_format": "lightgbm_text",
     "model_file": "model.txt",
     "preprocess": "none"
   }
   ```
   - Rust `ModelRegistry::load(dir) -> Box<dyn RankingModel>` 按 `model_format` 分发加载器（复用现有 `model_routing.json` 状态路由）。
   - Python `ml/model_ops/`（`validate` / `promote` / `archive` / `status`）按 `model_file` 与 `model_format` 校验和归档，不再写死 `model.txt`。

3. **Python 训练侧抽出 `RankModelAdapter` 协议**（放在 `ml/training/base.py`）：
   ```python
   class RankModelAdapter(Protocol):
       model_format: str
       def fit(self, X_train, y_train, *, groups, sample_weight, X_val=None, y_val=None) -> None: ...
       def predict(self, X) -> np.ndarray: ...
       def export(self, output_dir: Path, metadata: dict) -> Path: ...
   ```
   - 将最有价值的“时间切分 + 实际退出日隔离 + OOF 信号 + AKQuant 组合回测 + 发布门禁”与具体学习器剥离，后续横向对比 Ridge / ICIR / 浅层树只需新增约 80 行 Adapter。

4. **Python 折内预处理三件套接口**（均只在每折训练集内 `fit`，防止泄漏与算法间复制）：
   - `FoldFeatureSelector`（如 `AllFeatures` / 折内 `OrthoIcirSelector`）
   - `TargetTransformer`（如 `IdentityTarget` / `DayDemeanWinsorTarget`）
   - `SampleWeighter`（如 `UniformWeighter` / `ExpDecayWeighter`）
   - 仅沉淀接口与可配置机制，不写死单次实验超参（如 P1-A 的 24 维 / 40 日半衰期），默认行为保持与现状等价。
### 8. Python 侧最小收敛

- 新增 `ml/contracts/factor_manifest.py`：读取 Rust 导出的 `FactorManifest`，替换 `ml/dataset/rank_dataset.py` 中硬编码的列清单与重复版本号。
- 拆分 `ml/dataset/rank_dataset.py`（1,553 行）为：
  - `loader.py`：`CandidateFactorLoader`
  - `labels.py`：`ForwardLabelBuilder`（修正 `quartile_labels` 的 7/6/6/1 口径或显式改名并版本化 `label_scheme`）
  - `builder.py`：`RankDatasetBuilder`
- `ml/training/features.py` 的 `load_feature_manifest_with_levels` 统一改走 `FactorManifest.is_allowed_numeric(col)`（同时覆盖静态列与 `PrefixPattern` 上下文列），根治自定义 manifest 静默丢列问题。

## 分阶段实施路线

每阶段遵循小步 TDD：先补失败测试 → 实现 → 全量相关测试通过后再进入下一阶段。

| 阶段 | 核心交付 | 验收标准 | 兼容性与风险控制 |
|---|---|---|---|
| **Stage 1：因子契约、真 Bug 修复与死抽象清理** | 先修复两处真 Bug（`load_feature_manifest_with_levels` 放行上下文列、`stream_prepared_cache_factor_keys` 补齐申万二级加权列并加流式 schema 回归测试）；引入 `FactorWriter` 唯一键、`FactorManifest` 导出、Python `factor_manifest.py` 接入、固定日期 Rust/Python 数值 golden test；删除 `capability.rs` 与 `_macd_state_loader` 死参 | 现有 Rust/Python 测试全绿；2 个 Bug 各自有失败→通过的回归测试；golden test 逐字段数值一致；重复键写入测试触发失败 | 不改任何产物路径与字段名 |
| **Stage 2：因子子系统对象化** | 引入 `StockHistoryView`、`FactorFamily`、`FactorPipeline`；将 `registry.rs` 拆为 7 个职责模块；合并两处 `weekly_asof_closes`；统一 `prepared` 与 `candidate_payload` 入口 | `registry.rs` 解体完成；394+ Rust 测试全绿；`factors.json` 输出与重构前逐字节/逐字段等价 | 逐个 `FactorFamily` 迁移，每次提交保持测试绿 |
| **Stage 3：上下文、方法收口、推理接缝与展示层拆分** | 引入 `AppContext` / `RuntimeLayout` / `MethodSpec` / 需求驱动 `FactorEnricher` / 含日度广度的 `EntryContext`；引入 `RankingModel::score_batch` 与按 `model_format` 分发的 `ModelRegistry`；从 `main.rs` 拆出 `ChartRenderer` / `ReviewHtmlRenderer` / `ReviewTableFormatter` | `main.rs` 降至 ~300 行；B2/SCM 硬编码分支移出 `run.rs`；`LightGbmModel` 通过 `RankingModel` 运行且分数与重构前完全一致；新增 HTML/表格单测 | CLI 参数、退出码、输出格式 100% 兼容；`model_format`/`model_file` 缺省回退旧 `lightgbm_text` + `model.txt` |
| **Stage 4：数据层拆解、产物溯源与训练接缝** | `db.rs` 拆 4 私有子模块 + `MarketDataSource`（参数化 CZSC SQL，且由 `StockCacheMapper` 统一产出流式 schema 列清单）；引入 `ArtifactEnvelope<T>` / `ArtifactStore`；拆 `rank_dataset.py` 并明确/修正 `label_scheme`；抽出 Python `RankModelAdapter` + 折内预处理三件套（`FoldFeatureSelector` / `TargetTransformer` / `SampleWeighter`），并让 `model_ops` 按 `model_file`/`model_format` 处理产物 | 3 份 CZSC SQL 收敛为参数化生成且查询结果等价；流式 schema 与映射器一致测试通过；`run.json`/`ranked.json`/`display.json` 带版本与 `model_sha256`；标签性质测试与训练接缝契约测试通过 | `fetch_db_native_*` 短期保留薄转发；Python 过渡期兼容读无壳旧产物与无 `model_format` 的旧模型目录；不写死任何实验超参 |

## 风险与边界

- **未提交改动保护**：当前工作区存在 MA25 位置因子的未提交改动，实施前先确认其已提交或基于其当前状态推进，禁止覆盖或回退用户改动。
- **避免重构期改语义**：Stage 1–3 严格保持因子数值、排序结果和 CLI 输出不变；标签分档口径变更单独放在 Stage 4 并显式升级 `label_scheme`，不与结构重构混在同一个 commit。
- **文档测试调整**：`tests/docs_contract.rs` 后续应改为校验 `FactorManifest` 与 CLI schema，而非断言中文文档原句。
