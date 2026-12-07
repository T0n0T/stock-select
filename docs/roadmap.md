# 后续计划

截至 2026-12-08，`stock-select` 已落地短窗滚动线性排序流水线（`train rolling`、`linear_json`、`day_zscore`/`day_rank` 批量预处理）、统一 `market-regime` 市场状态与情绪周期门控、固定槽位回测（`--max-positions`）、只读选股产物契约 v2（整批 `run_id` 清单、单日 `select/` `< 50 KB`、盘中 `today_bar`）以及纯只读 5 列 `show` 命令，并完成旧画图/HTML/LLM 复盘功能退役；因子库版本为 `rust-factor-library-v13`（方法论与 3 年基准见 `docs/modeling-playbook-and-benchmarks.md`）。

## 已完成

- [x] 使用 `duckdb-neo` 读取 stock-cache 本地 DuckDB 和 Quack；prepared 缓存使用 Parquet schema 21，并校验价格基准和计算版本。
- [x] 接入个股多周期 CZSC、`stk_factor_pro`、Tushare `cyq_perf` / `cyq_chips`、大盘指数与申万二级行业上下文，以及 5 个 MA25 日/周位置因子，因子库升级至 `rust-factor-library-v13`。
- [x] 统一前复权价格口径，并按数据库证券身份映射去重，避免历史代码变更造成同一证券重复入样。
- [x] 删除旧策略实现及旧 THS 资金流、`index_ths_daily` 计算依赖；行业行情使用申万二级指数和本地行业资金流。
- [x] 完成 2023-02 至 2026-11-20 的 SCM 候选/因子补齐和可用性检查，基于规则退出标签完成滚动验证并发布 EOD 模型 `20261123T114344Z`。
- [x] 落地统一 Rust `market-regime`（双指数趋势 + TSP 4 维 0–100 环境分 + 4 阶段情绪周期 `launch/diffuse/climax/ebb`）与 `score_entry_policy` 情绪/水位/广度门控。
- [x] 落地短窗滚动重训流水线（`stock-select-ml train rolling`）、Rust `BatchPreprocessor` + `LinearRankModel`（`linear_json` 双端误差 `< 1e-15`）、自动跳过横截面零方差指数列及 schema 重复列去重。
- [x] 完成 PBM `v13`（2024–2026，10,902 行）与 SCM `v13`（2024–2026，12,952 行）3 年滚动 OOF 与 AKQuant 固定槽位对照实验，完成弱市专用模型与路由对照验证；分别为 PBM 生产候选 `P2` 绑定 `G7_LaunchClimaxOnly`、为 SCM 生产候选 `S1` 绑定 `G3b_MinScore65`，双端误差均 `< 2e-15` 且通过 `dry-run-promote` 与 `12-01..12-03` 实盘前向验证。
- [x] 升级 `review-list`：终端表格顶部展示市场状态/情绪/门控摘要，第五列显示 `开仓 / 原分` 或 `原分 / 归一`，补齐 `run` 与缓存路径的股票名称/行业；管道 TSV 保持纯六列兼容。
- [x] 完成 `src/factors/b2_scoring.rs` 阶段一清理（移除零调用 verdict/watch 与死计算 `score_b2_volume_behavior`）、消除 `src/cache.rs` 6 条 `dead_code` 告警，并修复 `scripts/render_charts.py` 缺失 `six` 依赖。
- [x] 收口 `ml/` 目录分层与命名语义债务：公共基础设施收敛进 `ml/core/`，跨层交易契约（`rule_exit`/`exit_indicators`/`score_gate`/`signal_bundle`）上提到 `ml/policy/` 消除 `training`/`model_ops` 对 `backtest` 的反向依赖，旧版 LightGBM 单轨隔离至 `ml/training/legacy/`，`training/labels.py` 语义重命名为 `training/target_utils.py`，`promote.py` 校验拆分至 `validate.py`，`native_parity.py` 升级为 `parity.py` 并提供 `model parity` CLI 别名；所有旧路径保留 `sys.modules` 兼容别名并新增 `tests/test_ml_architecture.py` 守护分层约束。
- [x] 完成 [Python 与 Rust 架构改进计划](superpowers/plans/2026-12-06-python-rust-architecture-improvement-plan.md) 阶段一至阶段五：补齐 `FactorFamily` 静态描述符与 `FactorManifest` 契约闭环、`FactorWriter` 4 类显式覆盖规则与补数合并守卫、固定日期真实 Rust 产物到 Python 的跨语言 parity golden、Python 特征筛选与外部因子加载统一收口至 `FactorManifest.is_allowed_numeric`、静态 `FactorFamily`/`FactorProfile`/`FactorEnricher` 注册目录校验，以及 `MethodSpec` 开仓/后置策略边界、LightGBM/`linear_json` 同输入分发与旧版 metadata 兼容、selection artifact 兼容性与原子写验证。
- [x] 完成 [Python 与 Rust 架构改进计划](superpowers/plans/2026-12-06-python-rust-architecture-improvement-plan.md) 阶段六（按基准决定数据路径优化）：基于 `2026-12-03` 生产默认 `TurnoverTop(5000)` 池真实单日基线落地候选作用域流式 Parquet 读取（`PreparedSelectionCache` + 并发快照句柄绑定）、单遍分组历史注入（`history_payloads_by_code`）与 `StockHistoryView` 借用零拷贝及 `ma25_semantic` 去重；独立 `run_selection` 提速 `9.49×–13.39×`、峰值 RSS 下降 `94.6%–95.4%`，全部产物保持 100% 逐字节 SHA-256 一致，非瓶颈项保持现状，完整报告见 [单日数据路径性能基准报告](benchmarks/2026-12-07-single-day-data-path-benchmark.md)。
- [x] 完成 [Python 与 Rust 架构改进计划](superpowers/plans/2026-12-06-python-rust-architecture-improvement-plan.md) 阶段七（标签口径独立决策与架构文档同步）及全阶段独立复审收口：固化固定期限 `label_scheme` 兼容策略并在 `grid` / `optuna` / `akquant` / `train lgbm-rank` 全路径落地透传与校验；同步更新 [architecture.md](architecture.md)、[model.md](model.md) 与历史设计稿归档状态，补齐 `train rolling` 生产导出 Manifest 校验、`FactorManifest` 缓存与外部 CSV 性能恢复、Python selection `schema_version` 上限校验与 `pyproject.toml` wheel 清单打包。
- [x] 完成 [stock-select 复盘与画图功能拆除方案](superpowers/plans/2026-12-07-stock-select-review-decommission-plan.md)（Phase 1 + Phase 3a + Phase 3b）：落地整批 `run_id` 原子清单、因子原子写与 `runs/<run_id>.factors.json` 快照隔离、盘中 `today_bar` 绑定、历史注入下沉至部分命中回退分支与 `select/` 减负（`< 50 KB/天`）；退役 `src/charts/`、`src/review/html.rs`、`src/engine/llm.rs`、`scripts/render_charts.py`、`ml/review/` 及 `chart`/`review`/`review-merge`/`review-list` 子命令；将 `src/review/` 重命名为 `src/display/`，推出纯只读 5 列 `show` 命令，并将选股产物契约升级至 `schema_version = 2`（Python `--source select` 与 Rust 均向后兼容 v1）。

## 近期

- [ ] 用校准结束日（`2026-11-30`）之后的新样本持续前推验证 PBM `P2 + G7 + Slot6` 与 SCM `S1 + G3b + Slot9` 的独立样本外表现。
- [ ] 为 B2 补齐 `v13` dataset → `train rolling` → AKQuant 固定槽位验证，并评估 `b2_scoring.rs` 阶段二（消融移除 `signal_type` 与 `adjust_b2_bottom_repair_macd_phase` 后彻底删除 `b2_scoring.rs`）。
- [ ] 构建统一的 `stock-select-ml dataset audit` 四层数据清洗体检 CLI。
- [ ] 如后续单日 DB 流式重算耗时增长，再基于阶段六基线（`70.64 s`）针对性评估 `screen` 端 DuckDB 查询或宽表写盘优化。

## 按变更需要推进

- [ ] 新增缓存类型时再独立 Parquet 编解码；新增因子族时再拆数据库字段映射，避免只按文件长度拆出转发模块。
- [ ] 依据实际维护成本，把 `main.rs` 中的命令编排逐步拆入私有模块。
