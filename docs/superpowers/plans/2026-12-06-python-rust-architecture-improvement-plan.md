# Python 与 Rust 架构改进计划

日期：2026-12-06  
状态：2026-12-06 审查基线。阶段一至阶段七已于 2026-12-07 全部完成验收。

## 目标

在保持 Rust 生产筛选与 Python 研究训练双运行时边界的基础上，补齐因子定义、训练契约和模型产物之间的可验证闭环。改进以现有模块为基础，先解决契约漂移和边界模糊，再按真实维护成本决定是否增加对象或拆分模块。

本计划基于当前分支的源码与测试。旧设计稿中描述的部分 Bug 和待实施对象已经落地，不应再作为当前缺陷重复处理。

## 当前架构判断

当前分层总体可继续沿用：Rust 负责行情读取、候选筛选、因子计算和生产推理；Python 负责数据集构建、训练、验证和回测。DuckDB 数据访问已拆为 `client`、`sql`、`mapper`、`repository` 等模块。Rust 因子路径已有 `StockHistoryView`、`FactorProfile`、`FactorFamily`、`FactorPipeline` 和 `FactorWriter`，模型侧已有批量 `RankingModel::score_batch` 与格式分发。Python 已有共享 `FactorManifest`、`RankDatasetBuilder`、`RankModelAdapter` 和折内预处理协议。Selection 产物也已有 `ArtifactEnvelope` 与 `ArtifactStore`。

建议保持这些边界，不再按旧设计稿整体重建对象架构。截至 2026-12-07，阶段一至阶段七已全部完成：因子计算声明与 `FactorManifest` 已形成可验证闭环，真实 Rust 产物到 Python 的跨语言 parity golden 已落地，Python 训练与数据集选列已统一收口至 `FactorManifest`，静态 `FactorFamily` / `FactorProfile` / `FactorEnricher` 注册目录与 `FactorWriter` 覆盖边界已通过契约测试固化，方法策略边界（`MethodSpec::entry_policy_default` 与 `post_rerank`）、LightGBM/`linear_json` 格式分发与旧版 metadata 兼容、selection artifact 的旧版读取/schema 上限/SHA-256 溯源/原子写均已收口验证，阶段六基于真实 `2026-12-03` 单日全市场基线完成候选作用域流式 Parquet 读取、单遍分组历史注入与 `StockHistoryView` 借用零拷贝三项局部优化并通过逐字节 parity 验证，阶段七亦已完成固定期限 `quartile_labels` / `label_scheme` 口径独立决策与量化评估、架构文档更新及历史设计稿状态归档。`src/main.rs` 和 `src/factors/registry.rs` 仍较大，但单凭文件行数不足以支持机械拆分；应按命令职责和可测试边界逐步整理。

### 因子注册边界

- `FactorFamily` 的计算实现通过 `family.rs` 静态对象和 `profile.rs` 的方法组合装配，目前没有可变的运行时因子计算注册表。
- `registered_enrichers()` 静态列出 CYQ 补数器。补数器会依据模型或策略需求在运行时选择执行，但这不等同于动态注册因子计算实现。
- `FactorManifest` 的动态前缀用于描述运行时出现的上下文列名，例如指数和申万行业列。这是列名模式，不是动态加载代码。
- 当前建议继续使用可审计的编译期静态目录。暂不加入全局可变注册表、插件加载或基于导入副作用的注册。若后续出现外部插件需求，再单独设计启动时构造、不可变注入且能校验名称冲突的注册表。

```mermaid
flowchart LR
    FAMILY["FactorFamily 静态实现"] --> PROFILE["FactorProfile 方法组合"]
    PROFILE --> PIPE["FactorPipeline"]
    PIPE --> FACTORS["Rust 因子产物"]
    PROFILE -->|"实际执行顺序与各 Family 的输出声明"| MANIFEST
    MANIFEST["Rust FactorManifest 生成器"] --> JSON["已提交 factor_manifest.json"]
    JSON --> PY["Python FactorManifest"]
    FACTORS --> PYDATA["Python 数据集与训练"]
    PY --> PYDATA
    METHOD["模型特征 / 后置策略需求"] --> ENRICH["静态 FactorEnricher 选择"]
    ENRICH --> FACTORS
```

### 优化原则

1. 先补契约测试，再调整生成逻辑；保持因子数值、模型特征顺序、CLI 行为和旧产物兼容。
2. 让 `FactorFamily` 描述计算输出，Manifest 生成器负责将计算因子映射为训练契约；训练专属类别、动态上下文前缀和有意排除项继续显式声明，不把所有概念揉成一个通用注册对象。
3. 仅在实际行为分歧需要稳定接口时扩展 `MethodSpec` 或策略对象。不要把所有方法判断都包装成抽象。
4. 性能优化先测量完整路径和峰值内存，再决定是否改借用、缓存或计算策略。
5. 标签口径、特征契约和代码结构分开变更，避免结构改造意外改变训练标签或已发布模型行为。

## 已落地基线

以下事项已存在或已在阶段一至阶段五完成收口，不作为后续阶段的从零建设任务：

- Rust `FactorPipeline`、`FactorFamily`、`FactorProfile`、`FactorWriter`、`StockHistoryView` 已形成因子计算对象边界；`FactorWriter` 普通写入严格检查重名，4 类跨/同 Family 显式覆盖与保留规则（`family_collision_policy`）以及后置补数合并守卫（`FactorWriter::merge_enricher_factors`）均已有对应契约测试。
- Rust `factor-manifest` 命令、已提交的 `ml/contracts/factor_manifest.json`、Python Manifest 解析器、JSON 字节一致性测试及 Family 描述符到 Manifest 的静态契约校验均已落地。
- 指数/申万上下文动态列已被 Manifest 描述；Python 数据集 schema、特征选择与外部因子加载路径均已统一收口到 `FactorManifest.is_allowed_numeric(method, column)`。
- `StockCacheMapper::stream_prepared_cache_factor_keys()` 已集中流式缓存字段清单，相关映射测试已存在。
- Rust `RankingModel`、`ModelRegistry` 已支持批量评分与 LightGBM/`linear_json` 格式分发，同输入契约与旧版缺省/`null` metadata 兼容已在阶段五补齐验证；Python 已有对应 Adapter 和训练预处理接口。
- Selection 产物已有版本、因子库版本、prepared schema 与可选模型 SHA-256 哈希的信封结构，阶段五已补齐旧版无信封读取、schema 上限与非法类型拒绝、以及唯一临时文件原子写验证并接入 CLI 读取路径。
- `src/db.rs` 已不存在，数据库职责已拆到 `src/db/` 子模块。不得继续把旧的 4,116 行 `db.rs` 当作当前结构。
- 原 `tests/test_factor_manifest_contract.py` 中手工构造字典用例已改名为 `test_synthetic_factors_json_loader_and_dataset_row_preservation` 专测 Python loader；真实 Rust 因子产物到 Python 的跨语言 parity golden 已由 `tests/factor_parity_golden.rs` 与 `RealRustFactorParityGoldenTest` 覆盖。

## 任务拆分

### 阶段一：因子声明与 Manifest 闭环

**优先级：P0**  
**目标：** 避免因子已计算但未被 Manifest、训练数据或模型候选特征识别。

- 为各 `FactorFamily` 声明稳定的输出描述符，逐步移除默认空描述符作为实际实现的兜底状态。
- 调整 Manifest 生成逻辑，使静态计算列可由 Family 描述符校验或生成。方法训练类别、训练专用 MACD 列、上下文动态前缀和显式排除列保留为独立的契约信息。
- 对 `FactorWriter::insert_overwrite` 和 `extend_overwrite` 建立明确的覆盖规则。跨 Family 重名默认测试失败，只有有意覆盖时使用可审查的显式策略。
- 扩展契约测试，覆盖每个方法实际选择的 Family、描述符、输出键、Manifest 静态列和动态前缀。允许的非训练因子与别名应有明确分类，不能靠未声明遗漏通过。
- 保持 Rust `factor-manifest` 输出与已提交 JSON 一致，并验证 Python 解析后的静态和动态规则一致。

**验收标准：** 新增静态输出因子时，测试能指出 Family 描述、计算输出、Manifest 或训练类别中的缺项；所有显式覆盖点可定位；`factor-manifest` 与提交的 JSON 完全一致。结构收敛不得造成非预期的因子清单或特征顺序漂移；有意删改字段时，须作为独立的训练契约变更记录影响范围、版本与旧模型兼容策略。

**阶段一实现记录（2026-12-07）**

| 方法 | 原始静态列 | 训练类别 | 专用 MACD 数值列 |
| --- | ---: | ---: | ---: |
| B2 | 350 | 18 | 3 |
| SCM | 438 | 17 | 0 |
| PBM | 438 | 17 | 0 |

各方法的历史因子按同一入口枚举 14 个 Family，其中 11 个由方法组合选择，末尾依次处理公开数据库输入、STK 快照和兼容别名。Manifest 另行纳入行字段、市场状态和 CYQ 列。B2 显式排除 STK 扩展列，SCM/PBM 排除 `cyq_cost_85_to_close_pct`。原始价格、滚动计算中间量和盘中诊断的排除项逐列记录在 [契约校验器](../../../src/factors/manifest/contract.rs)。

开发和测试构建按已有来源、后写来源和键校验覆盖规则。SCM/PBM 的 MA25 语义按训练口径重算 12 个字段，其中包含短历史回退。公开数据库输入和 STK 快照按既有优先级写入，别名补齐空位并保留已有目标值。模型使用的 `env` 来自数据集的环境上下文。B2 `signal_type` 的消融版本和旧模型复现方法见 [模型契约](../../model.md#b2-训练契约变更2026-12-06)。

### 阶段二：真实 Rust 产物到 Python 的 parity golden

**优先级：P0**  
**依赖：** 阶段一完成 Manifest 约束盘点后并行推进。

- 准备可重复的 Rust 因子输入样本和固定配置，实际调用 Rust 因子计算入口生成 `factors.json`。
- 将该产物交给 Python loader、dataset builder 和 Manifest 选列路径，比较双方支持字段的数值、类别和缺失值语义。
- Golden 样本覆盖静态数值、类别、别名、动态指数/申万列及明确排除项，并记录因子库版本。
- 将当前手工构造字典测试保留为 Python loader 的单元测试，改名以准确表达其覆盖范围。

**验收标准：** 至少一个固定样本来自 Rust 真实计算结果；Rust 产物经过 Python 正常入口后关键字段逐字段相等或符合既定浮点容差；改变 Rust 输出字段、Python 清洗或 Manifest 规则时测试能失败。

**阶段二实现记录（2026-12-07）**

- 原手工构造字典用例已保留并改名为 `test_synthetic_factors_json_loader_and_dataset_row_preservation`，用于单测 Python loader 与数据集保留逻辑。
- 新增离线 Rust 固定样本导出测试 [factor_parity_golden.rs](../../../tests/factor_parity_golden.rs)（固定日期 `2026-11-20`、262 个工作日 1 年行情窗口与 3 股截面），依次走生产入口 `run_screen_with_loader` + `load_prepared_cache`、`build_candidate_factor_rows`（经 `FactorPipeline::for_method` 与 `FactorProfile::history_families()`）、离线 `enrich_factor_rows_with_provider` 与 `FactorArtifactWriter`，在临时目录生成 `b2`/`scm`/`pbm` 三方法的真实 `factors.json` 与 `manifest.json`，未改动生产 CLI 参数与产物格式。
- 在 [test_factor_manifest_contract.py](../../../tests/test_factor_manifest_contract.py) 新增 `RealRustFactorParityGoldenTest`，将真实产物送入 `CandidateFactorLoader`（`load_factor_artifact_rows`、`merge_factor_artifact_values`、`load_candidate_rows`）、`RankDatasetBuilder`（`build_dataset_rows`、`write_dataset` CSV 往返）与 `FactorManifest` / `select_feature_columns` / `load_feature_manifest`。除逐字段核对独立推导的数值（注明 `1e-4` / `1e-12` 容差）、布尔、UTF-8 类别、缺失值（`null -> ""` 区分于数值 `0.0`）、别名、3 个动态指数/申万前缀及显式排除项（含 `REVIEW_ONLY_FACTOR_KEYS`、`_` 私有输入、v13 移除的 B2 `signal_type`、THS 大小写无关过滤和方法专属排除项）外，还对真实 `factors.json` 全部字段做全量清扫核对（B2 411 列、SCM/PBM 各 398 列），并验证数值/缺失值/布尔/类别/版本漂移均会触发测试失败。
- TDD 验证记录：先在 [test_factor_manifest_contract.py](../../../tests/test_factor_manifest_contract.py) 编写 `RealRustFactorParityGoldenTest` 复现红灯（Rust 离线导出测试缺失），再新增 [factor_parity_golden.rs](../../../tests/factor_parity_golden.rs) 并对照 `semantic.rs` / `macd_trend_state.rs` 公式修正 2 处首跑预期后全绿。

### 阶段三：Python 特征筛选统一走 Manifest

**优先级：P1**  
**依赖：** 阶段一的 Manifest 规则稳定。

- 将 `ml/training/features.py` 的数值列筛选改为调用 `FactorManifest.is_allowed_numeric(method, column)`，统一静态字段、类别排除和动态前缀规则。
- 清理 `ml/dataset/schema.py` 与训练 feature loader 中重复表达 Manifest 允许规则的代码。保留数据集列序列化所需的列排序和非模型上下文列语义。
- 保持 `available_columns`、用户排除项、重复列去重和类别层级行为不变。
- 增加跨方法用例，涵盖静态合法列、合法动态列、旧 THS 前缀拒绝、类别误入数值列拒绝、未声明普通列拒绝。

**验收标准：** 所有 Python 训练、评分和回测调用均通过统一 Manifest 规则；现有 feature manifest 输出顺序和列集合不变；合法指数/申万动态列继续保留。

**阶段三实现记录（2026-12-07）**

- 在 [factor_manifest.py](../../../ml/contracts/factor_manifest.py) 新增不可变方法 `FactorManifest.with_method_raw_factor_columns`，零拷贝快路径支持测试期 `METHOD_RAW_FACTOR_COLUMNS` 覆盖，并自动保持跨方法 `raw_categorical_columns` 隔离。
- 清理 [schema.py](../../../ml/dataset/schema.py) 中 3 处硬编码 `if method in {"scm", "pbm"}:` 方法分支，改由 `_FACTOR_MANIFEST.method_spec(method)` 直接驱动；新增 `factor_manifest_for_method` 与 `is_allowed_numeric_column`，完整保留数据集列序列化排序和非模型上下文列语义。
- 将 [features.py](../../../ml/training/features.py)（`raw_numeric_columns_for_method`、`select_feature_columns`、`load_feature_manifest_with_levels`）与 [loader.py](../../../ml/dataset/loader.py)（`external_feature_columns_for_method`、`load_external_feature_rows`、`merge_external_feature_values`）全部收口到 `FactorManifest.is_allowed_numeric(method, column)`，消除重复的静态+动态允许规则，同时修补 B2 的 5 个 `macd_state_*` 兼容类别别名此前会混入 `select_feature_columns`/`load_feature_manifest` 数值列的问题。
- 在 [test_lgbm_training_features.py](../../../tests/test_lgbm_training_features.py) 与 [test_factor_manifest_contract.py](../../../tests/test_factor_manifest_contract.py) 增加跨方法回归用例，覆盖静态合法列、3 个合法动态前缀、大小写 THS 拒绝、类别误入数值列（含 B2 `macd_state_*` 别名）拒绝、未声明普通列拒绝以及 `available_columns`/`excluded_features`/去重/列序/`categorical_levels` 保持不变。
- TDD 验证记录：先新增跨方法测试复现红灯（缺失 `with_method_raw_factor_columns` 且 B2 5 个 `macd_state_*` 类别别名漏入数值特征列），再依次收口 `factor_manifest.py`、`schema.py`、`features.py` 与 `loader.py` 转绿。

### 阶段四：因子与补数器注册语义收口

**优先级：P1**

- 将“因子 Family 编译期静态组合”和“Enricher 静态注册、按需求动态执行”记录为稳定架构约束，并为两者补充注册目录测试。
- 测试 Family ID 唯一、方法组合稳定、Enricher ID 唯一、每个支持特征最多匹配预期补数器，补数器执行顺序稳定。
- 保持 `FactorProfile` 作为方法到 Family 组合的明确映射。若未来确有外部扩展需求，另开任务设计不可变 registry builder，不在本阶段加入插件机制。
- 审查 `FactorWriter` 的显式覆盖与补数器输出合并，保证被允许的后写覆盖有对应测试和理由。

**验收标准：** 不存在依赖全局可变状态或导入副作用的注册；测试能发现重复 ID、错误的 Family 组合和补数器匹配歧义；当前 CYQ 按模型与后置策略需求触发的行为不变。

**阶段四实现记录（2026-12-07）**

- 在 [family.rs](../../../src/factors/family.rs) 与 [profile.rs](../../../src/factors/profile.rs) 新增编译期静态全量目录 `ALL_FACTOR_FAMILIES`（15 个静态 Family）及测试期目录校验器 `validate_family_catalog`、`validate_profile_composition`、`validate_registered_profiles`，固化“因子 Family 编译期静态组合”约束并验证 ID 唯一性、可达性、三方法组合稳定性以及异常目录检测；保持 `FactorProfile` 作为显式方法映射，未引入全局可变注册表或插件机制。
- 在 [writer.rs](../../../src/factors/writer.rs) 完整审计并覆盖测试 `family_collision_policy` 的全部 4 类批准规则（`earlier -> ma25_semantic` 12 键 `Replace`、`db_extras -> stk_factor_pro` 72 列 `Replace`、`db_extras` 公开数据库字段兼容 `Replace`、`db_extras / ma25_semantic -> schema_alias` `KeepExisting`）及未批准组合拒绝；新增 `FactorWriter::merge_enricher_factors` 并将 [cyq.rs](../../../src/factors/cyq.rs)（导出 `CYQ_FACTOR_NAMES`）与 [cyq_chips.rs](../../../src/factors/cyq_chips.rs) 统一接入，确保补数阶段允许按当日数据覆盖行内已有同名声明字段，同时在开发/测试严格模式下拦截任意越权写入。
- 在 [methods/mod.rs](../../../src/methods/mod.rs) 为 `FactorEnricher` 增加 `output_features()` 声明与测试期校验器 `validate_enricher_catalog`，固化“Enricher 静态注册、按需求动态执行”约束，验证 `cyq_perf -> cyq_chips` ID 唯一、执行顺序稳定、与全量 Manifest 列及 `b2_cyq_post_rerank` 需求无歧义匹配、以及两补数器依次合并互不覆盖且更新陈旧 CYQ 字段；同时将上述稳定架构约束同步记录至 [architecture.md](../../architecture.md#因子与补数器注册约束)。
- TDD 验证记录：按 3 步先红后绿执行——（1）先加 `factors::profile` 目录与组合测试触发未定义符号编译红灯，补齐 `ALL_FACTOR_FAMILIES` 与校验器转绿；（2）先加 `factors::writer` 4 类覆盖规则与 `merge_enricher_factors` 测试触发编译红灯，实现并接入 `cyq.rs` / `cyq_chips.rs` 转绿；（3）先加 `methods` 目录校验与离线合并测试先触发编译红灯、再触发 `scm` 排除 `cyq_cost_85_to_close_pct` 的契约校验红灯，对齐契约后全绿。阶段一改动在本次会话前已存在于未提交工作区，若需从 Git 历史核验分阶段收口，建议将当前改动按阶段拆分提交。

### 阶段五：方法行为与模型/产物边界验证

**优先级：P1**

- 盘点 `screening`、`engine/run` 和训练流程中的方法分支。仅将稳定的行为差异归入 `MethodSpec`、`PostRerankPolicy`、`EntryPolicy` 等已有接口；简单的穷举分发保留明确 `match`。
- 特别验证 SCM 开仓策略和 B2 CYQ 后置调整的启用来源，明确模型 metadata、方法默认行为和用户显式配置之间的优先级。
- 为 LightGBM 与 linear_json 添加相同输入下的格式分发契约测试，覆盖旧 metadata 缺省字段的兼容路径。
- 验证 selection artifact 的旧版本读取、schema 上限校验、模型 SHA-256 溯源和原子写行为。
- 不为尚未使用的 ONNX、CatBoost 或其他模型格式增加接口或实现。

**验收标准：** 三种方法现有行为和分数不变；模型格式/旧 metadata 有明确测试；产物兼容性边界可复现；新增方法分歧能落到清楚的策略接口，而非散布在计算细节中。

**阶段五实现记录（2026-12-07）**

- **方法分支盘点与策略边界收口**：盘点 `src/screening/`、`src/engine/`、`src/methods/` 与 `ml/` 全部方法分支；保留简单穷举分发（`run_screen_strategy`、`turnover_top_pool_row_allowed`、`default_model_dir`、`Method::as_str/from_str`）为显式 `match`，在 [methods/mod.rs](../../../src/methods/mod.rs) 新增 `EntryPolicyDefault`（`MetadataOnly` / `ObserveWhenUncalibrated`）挂入 `MethodSpec`，将 [run.rs](../../../src/engine/run.rs) 与 [entry.rs](../../../src/engine/entry.rs) 两处分散的 `Method::Scm` 未校准兜底判断统一收口至 `spec.should_assess_entry(...)` 与 `spec.marks_uncalibrated_display()`。
- **启用来源与优先级验证**：在 [score_entry_policy.rs](../../../tests/score_entry_policy.rs) 与 [cli_run.rs](../../../tests/cli_run.rs) 补齐端到端优先级回归，明确并验证：（1）开仓策略优先级为「用户显式 `--model-path`/`--model-feature-metadata-path` 覆盖 > `model_metadata.json` 的 `score_entry_policy`（校验方法、SHA-256、盘后与校准截止日）> `MethodSpec::entry_policy_default`（SCM 默认标注未校准观察，B2/PBM 默认 `MetadataOnly`）」；（2）B2 CYQ 后置调整由 `MethodSpec::post_rerank` 默认启用（盘后即使模型 metadata 未声明 CYQ 特征也触发 `cyq_perf` 补数，盘中跳过），仅调整 `model_score` 不改 `raw_model_score` 并响应 `--environment-state` 覆盖，SCM/PBM 不启用。
- **模型格式分发与旧 metadata 兼容**：在 [engine_inference.rs](../../../tests/engine_inference.rs) 新增 LightGBM 与 `linear_json` 同输入批次分发契约及旧版 metadata 缺省/`null` 字段回归；复现并修复 [inference.rs](../../../src/engine/inference.rs) 中 `ModelRegistry::resolve_model_file` 将 `"model_file": null` 误判为错误及未拦截纯空白路径的问题；保持仅支持 `lightgbm_text` 与 `linear_json`，显式拒绝 `onnx` / `catboost` 等未接入格式。
- **Selection 产物兼容性与原子写**：在 [artifacts.rs](../../../src/engine/artifacts.rs) 新增 `ArtifactStore::read_validated_path`（兼容旧版无 `schema_version` / `null` 产物，拒绝超上限及非整数类型 `schema_version`）、`sha256_bytes_hex`、`compute_routed_model_sha256` 与 `ArtifactProvenance::for_routed`，加固 `write_selection_json`（经 `write_atomic_bytes_with_ops` 先序列化再写进程+序号唯一临时文件并在写入或重命名失败时清理不破坏原文件）；同步接入 [main.rs](../../../src/main.rs)、[renderer.rs](../../../src/charts/renderer.rs) 与 [html.rs](../../../src/review/html.rs) 读取路径。
- **加载期与路由模型 SHA-256 溯源补闭环**：在 [inference.rs](../../../src/engine/inference.rs) 让 `LightGbmModel`（经 `LightGbmRuntimeModel::from_bytes`）与 `LinearRankModel` 从同一份内存字节加载并计算 `RankingModel::model_sha256()`，在 [run.rs](../../../src/engine/run.rs) 与 [entry.rs](../../../src/engine/entry.rs) 改用加载期哈希校验开仓策略与生成产物溯源、移除 `.ok()` 静默吞错；路由模型加载时同步捕获 `model_routing.json` 与全部子模型哈希，生成确定性组合 `model_sha256` 并记录 `routing_manifest_sha256` 与 `routed_model_sha256`。
- **原子写失败分支与路由溯源验证**：在 [engine_artifacts.rs](../../../tests/engine_artifacts.rs)、[engine_inference.rs](../../../tests/engine_inference.rs)、[cli_run.rs](../../../tests/cli_run.rs) 与 [cli_review_list.rs](../../../tests/cli_review_list.rs) 补齐旧版读取、schema 上限/非法类型拒绝、单模型加载后替换文件免疫、缺失哈希显式报错、路由模型组合与子模型 SHA-256 变更联动，以及真实操作系统目录重命名失败/只读目录写入失败和注入部分写/重命名失败的临时文件清理测试。
- TDD 验证记录：按 5 步严格先红后绿执行——（1）先加 `MethodSpec` `EntryPolicyDefault` 与开仓优先级测试触发编译红灯，实现并收口 `run.rs`/`entry.rs` 转绿；（2）先加 LightGBM/`linear_json` 同输入及旧版 metadata 测试复现 `resolve_model_file` 拒收 `"model_file": null` 红灯，修复后转绿；（3）先加 `engine_artifacts` 与 `cli_review_list` schema 上限/非法版本测试复现编译及 `review-list` 放行 `schema_version: 99` 红灯，实现并接入读取链路转绿；（4）先加加载期单模型/路由模型 SHA-256 溯源测试触发编译红灯，前移哈希至加载期并补齐路由组合哈希转绿；（5）先加部分写/重命名失败与真实文件系统失败测试触发编译红灯，提取 `write_atomic_bytes_with_ops` 验证两类清理分支转绿。

### 阶段六：按基准决定数据路径优化

**优先级：P2**

- 对完整单日路径分段记录数据库读取、prepared 缓存、因子计算、推理、产物写入耗时及峰值内存。
- 针对 `StockHistoryView` 借用与 owned 输入路径，以及 FactorRow/db factor 合并等实际热点记录基线。
- 仅对主耗时且能保持语义的路径提出局部优化，包含格式转换成本和内存变化。

**验收标准：** 报告注明数据范围、机器与测量方式；优化前后使用同一输入对比；性能收益达到预先写明的阈值且数值 parity 通过才合并。无明确收益时保留现有实现。

**阶段六实现记录（2026-12-07）**

- **完整单日基准工具与报告**：新增只读可复现基准示例 [bench_single_day.rs](../../../examples/bench_single_day.rs)（支持 `--mode full`、`--mode run-only` 与 `--include-db`），在 Intel i7-14700KF / 15 GiB RAM Linux 机器上针对 `2026-12-03` 真实全市场缓存（`1,337,183` 行、`5,609` 股、`261.94 MiB` 主 Parquet + `3.18 MiB` `2,057` 列上下文 Parquet）分段采集 DB 流式筛选、prepared 缓存读写、历史注入、市场状态聚合、`StockHistoryView` 借用/Owned、逐 Family 因子计算、模型推理、产物写入耗时与峰值 RSS，完整基准与对比报告见 [单日数据路径性能基准报告](../../benchmarks/2026-12-07-single-day-data-path-benchmark.md)。
- **达标局部优化与同输入实测收益（5 次中位数，零新增依赖）**：
  1. **候选作用域流式 Parquet 读取器**：在 [market_state.rs](../../../src/factors/market_state.rs) 新增 `MarketStateByDateAccumulator::observe_values`，在 [cache.rs](../../../src/cache.rs) 新增 `PreparedSelectionCache` 与 `load_prepared_selection_cache_for_mode`（Pass 1 用 `ProjectionMask` 投影 ≤10 列流式完成全市场状态聚合与完整元数据/行数/窗口校验，Pass 2 按命中 Row Group 仅解码候选股，`.context.parquet` 全行校验并仅向候选股合并上下文列），接入 [run.rs](../../../src/engine/run.rs) 与 [main.rs](../../../src/main.rs)（`resolve_prepared_market_environment`），保持 `load_prepared_dataset_for_mode` 与无缓存 DB 回退路径不变；
  2. **单遍分组历史注入**：在 [cache.rs](../../../src/cache.rs) 新增 `history_payloads_by_code` 替代 `inject_prepared_history_if_available` 中的逐票 $O(C \times N)$ 线性扫描（`pbm` 从 `834.36 ms` 降至全量 `107.02 ms` / 候选作用域 `53.54 ms`）；
  3. **`StockHistoryView` 借用零拷贝与 `ma25_semantic` 去重**：在 [history.rs](../../../src/factors/history.rs)、[macd_trend_state.rs](../../../src/factors/macd_trend_state.rs)、[macd.rs](../../../src/factors/macd.rs)、[czsc.rs](../../../src/factors/czsc.rs)、[semantic.rs](../../../src/factors/semantic.rs) 与 [family.rs](../../../src/factors/family.rs) 移除借用路径上的 `as_input_rows()` 物化与 `ma25_semantic` 双次 `prepared_rows`/MACD 分类，`pbm` 借用路径从 `120.85 ms` 降至 `27.53 ms`（4.39×，Owned 从 `62.61 ms` 降至 `27.91 ms`，`ma25_semantic` 从 `37.10 ms` 降至 `1.22 ms`）。
  - **独立进程端到端 `run_selection` 收益（对齐生产默认 `TurnoverTop(5000)` 池，`27c292f` 基线 vs 当前实现含并发快照句柄绑定）**：`pbm`（27 候选，与生产 `candidates/2026-12-03.pbm.json` 100% 一致）中位耗时 `10,716.5 ms -> 1,129.8 ms`（9.49×，-89.5%）、峰值内存 `6,108.2 MiB -> 331.7 MiB`（-94.6%）；`scm`（4 候选，本地缓存 CYQ）`9,859.6 ms -> 736.6 ms`（13.39×，-92.5%）、峰值内存 `6,108.3 MiB -> 281.7 MiB`（-95.4%）；`b2` 当日 `0` 候选。
  - **并发一致性加固**：`src/cache.rs` 所有 prepared 写路径改为临时文件原子 `rename` 并在主/上下文 Parquet footer 与 `meta.json` 写入同代 `stock_select_snapshot_id` / `has_context_file`；`open_consistent_prepared_cache_snapshot` 校验三文件句柄 `FileIdentity` 与跨文件 `snapshot_id` 一致性且全程复用绑定句柄，彻底杜绝并发 `screen --recompute` 跨 pass 或部分发布窗口混拼两代快照（同时兼容无 `snapshot_id` 旧缓存）。
  - **100% 逐字节 Parity**：`pbm`（27 候选）与 `scm`（4 候选）的 `candidates.json`、`factors.json`、`ranked.json`、`feature_vectors.json`、`display.json` 优化前后 SHA-256 逐字节完全一致。
- **未达标项明确保持现状**：模型推理（`< 1.3 ms`）、产物写入（`< 35 ms`）、`db_extras`/`FactorWriter` 合并（`8–9.5 ms`）、Polars/二进制重写与 DB 流式重算（`70.64 s`，每日一次）均不改动。
- TDD 验证记录：按 2 步先红后绿执行——（1）先在 [prepared_cache.rs](../../../tests/prepared_cache.rs) 新增多股 `load_prepared_selection_cache_for_mode` 完整一致性、空候选与异常元数据/上下文拒绝及 `history_payloads_by_code` 回归复现编译红灯，实现流式读取与单遍注入并接入 `run.rs`/`main.rs` 转绿；（2）先在 [pipeline.rs](../../../src/factors/pipeline.rs) 新增 `borrowed_pipeline_avoids_input_row_materialization_and_matches_owned_for_all_methods` 复现借用路径触发 `as_input_rows()` 物化红灯，完成零拷贝 `StockHistoryView` 适配与 `semantic` 去重后全绿。

### 阶段七：标签口径独立决策与架构文档同步

**优先级：P2**

- 单独审查 `quartile_labels` 的历史默认口径与现有 `label_scheme` 兼容策略。确认默认采用旧口径、迁移到等分位口径或显式改名，并量化对历史数据集和模型训练的影响。
- 不将标签语义变更与阶段一至五的结构任务放进同一变更。
- 按阶段一至五的实际实现更新 `docs/architecture.md` 的模块图、数据流和模型格式说明，明确静态 Family、需求驱动 Enricher、Manifest 生成和 Python 消费边界。
- 清理旧设计稿中的“db.rs 未拆分”“上下文动态列丢失”“模型仅 LightGBM”等过时状态描述，或标为历史方案并指向本计划。

**验收标准：** 标签方案有版本、兼容策略和影响说明；架构文档与源码入口一致；历史设计稿不会被误读为当前待实施状态。

**阶段七实现记录（2026-12-07）**

- **标签口径独立决策与实证量化**：
  - 全面盘点 `quartile_labels`、`label_scheme`、`exit_quartile_labels` 及生产训练目标：当前 `v13` 三方法 `rank_dataset.csv`（`2024-01-02..2026-11-30`，`pbm` 10,902 行 / `scm` 12,952 行 / `b2` 19,332 行）均 100% 为 `legacy_35_65_95`；切换至 `equal_quartile_v1` 会使 **37.62%–42.93%** 样本 `rank_label_3d` 档位翻转（3 档占比由 `3.55%–6.18%` 升至 `22.67%–23.69%`）。
  - 5 折滚动 LightGBM `lambdarank` 对照实验（120d/20d, purge=4, `raw_numeric`）表明切换后三方法并非单调占优（`pbm` RankIC `0.0259 -> 0.0219` / Top3 `-0.4053% -> -0.4224%`；`scm` `-0.0984 -> -0.0316` / `-0.0792% -> +0.1459%`；`b2` `0.0173 -> 0.0155` / `+0.0732% -> +0.5064%`），且生产推荐主轨 `train rolling`（`Ridge` / `ICIR`）直接回归连续 `exit_net_return`，不受固定期限分档影响；规则退出排序 `rank_label_exit` 继续独立使用同收益同档的等四分位 `exit_quartile_labels`。
  - **正式决策**：保持固定期限 `--label-scheme` 在 `dataset build` 与 `akquant` 调参默认值为 `legacy_35_65_95` 以保证历史数据集与旧实验可复现；`tune lgbm-rank`（`grid` / 默认 `optuna` / `akquant`）与 `train lgbm-rank` 均支持显式传入 `--label-scheme equal_quartile_v1` 并按实际回算生效与落盘 `label_scheme`（不传时 `grid`/默认 `optuna` 保留 CSV 现有标签，`akquant` 回落 `legacy_35_65_95`）；详见 [model.md](../../model.md#2-构建训练集)。
- **架构文档与历史设计稿同步**：
  - 同步更新 [architecture.md](../../architecture.md)：按阶段一至六实际源码刷新子命令清单（补齐 `clean-intraday`、`model-predict`、`factor-manifest`、`market-regime`）、运行时架构全图（排序赋 `model_rank` 后再执行 `EntryPolicy`）、数据流与跨语言契约图、双模型格式（`linear_json` / `lightgbm_text`）、静态 `FactorPipeline` / 需求驱动 `FactorEnricher` / `FactorManifest` 单一真源 / `PreparedSelectionCache` 流式读取与 `ArtifactStore` 边界，移除已完成的 `src/db.rs` 拆分待办并同步阶段六 Polars 基准结论。
  - 为历史设计稿 [2026-12-04-architecture-object-refactor-design.md](../specs/2026-12-04-architecture-object-refactor-design.md) 与 [pbm-plan-a-modeling-and-refactor.md](../../pbm-plan-a-modeling-and-refactor.md) 顶部/章节补充明确的 2026-12-07 历史归档与已落地项说明，避免被误读为当前待办；同步更新 [roadmap.md](../../roadmap.md)（标记阶段七完成并移除已完成的 `db.rs` 拆分待办）。
- **全阶段独立复审收口修复（2026-12-07）**：
  - 阶段三：`train rolling --numeric-columns` 与公开 `RollingTrainingPipeline.fit_production_model()` 均强制通过 `validate_production_feature_columns` 校验目标 method 的 `FactorManifest`（省略 `method` 时自动从单方法样本行推断，无 method 声明则显式报错，绝不静默跳过；CLI `--skip-production-export` 保留研究列放行）；`MethodFactorManifest` 预计算缓存 `frozenset`、`FactorManifest.numeric_column_predicate` 收敛单一真源判据并消除 `loader.py` 规则重复、`schema.py` 缓存方法 Manifest 视图，将 `120×250` PBM 外部 CSV 读取/合并耗时从 `209 ms / 431 ms` 恢复至 `5.15 ms / 8.79 ms`；
  - 阶段五：`review-merge` 保留原 `display.json` 验证信封（`schema_version` / `provenance`）并原子写回；Rust `ArtifactStore::read_validated_path` 与 Python `CandidateFactorLoader._read_selection_payload` 统一对齐版本契约（兼容旧版缺失及 `schema_version: null` 的扁平/嵌套 `payload`，双方一致拒绝 `0`、非法类型与超上限未来版本）；
  - 阶段六：`src/cache.rs` 以原子写 + 跨文件 `stock_select_snapshot_id` 校验 + 句柄绑定彻底消除并发两代混读（覆盖仅替换主文件/上下文文件的部分发布窗口），[bench_single_day.rs](../../../examples/bench_single_day.rs) 对齐生产默认 `TurnoverTop(5000)` 股票池并完成同输入重测与 100% SHA-256 parity；
  - 阶段七与打包：`grid`/默认 `optuna`/`train lgbm-rank` 落实 `--label-scheme`，且下游 `trial_params.py` / `score export-lgbm` / `controlled_rerank.py` / `score_blends.py` 均完整继承并应用 trial 报告中的 `label_scheme` 并写入摘要与 `model_metadata.json`；`architecture.md` 修正排序→开仓门控与 `factors.json` 双路径落盘顺序、`model.md` 补齐 `review-only` / `box_mid_position_120d_pct` 契约说明、`pyproject.toml` 将 `ml/contracts/factor_manifest.json` 纳入 wheel `package-data` 并验证打包。
- TDD 验证记录：所有阶段七与收口修复均按先红后绿补齐自动化测试（[cache.rs](../../../src/cache.rs)、[engine_artifacts.rs](../../../tests/engine_artifacts.rs)、[cli_review_flow.rs](../../../tests/cli_review_flow.rs)、[test_rolling_training_pipeline.py](../../../tests/test_rolling_training_pipeline.py)、[test_factor_manifest_contract.py](../../../tests/test_factor_manifest_contract.py)、[test_dataset_labels_and_loader.py](../../../tests/test_dataset_labels_and_loader.py)、[test_backtest_tuning.py](../../../tests/test_backtest_tuning.py)、[test_lgbm_score_export.py](../../../tests/test_lgbm_score_export.py)、[test_ml_documentation.py](../../../tests/test_ml_documentation.py)）。

## 推进顺序与变更约束

```mermaid
flowchart TD
    A["阶段一：声明与 Manifest 闭环"] --> B["阶段二：真实 Rust/Python parity"]
    A --> C["阶段三：统一 Python 选列"]
    B --> D["阶段五：方法与模型契约"]
    C --> D
    A --> E["阶段四：静态注册语义"]
    D --> F["阶段六：基准后优化"]
    D --> G["阶段七：标签决策与文档同步"]
```

- 每项代码改动遵循项目 TDD 约束，先增加能复现缺口的失败测试，再实现并验证。
- 阶段一至五的结构改造不得静默改变因子值、特征顺序、模型分数、标签语义或 CLI 输出。有意改变特征契约时须单独说明并验证对数据集和旧模型的影响。
- 每阶段独立提交，按影响范围运行 Rust 与 Python 相关测试。跨语言产物变更需同时通过 `factor-manifest` 一致性测试和 parity golden。
- 旧设计稿中的 `AppContext`、`MarketDataSource` 等建议是否继续扩展，应根据现有调用复杂度单独判断，不以完成旧稿为目标。
