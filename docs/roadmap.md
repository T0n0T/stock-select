# 后续计划

截至 2026-12-06，开发分支 `refactor/training-inference-pipeline` 已落地短窗滚动线性排序流水线（`train rolling`、`linear_json`、`day_zscore`/`day_rank` 批量预处理）、统一 `market-regime` 市场状态与情绪周期门控、固定槽位回测（`--max-positions`）及新版 `review-list`，因子库版本为 `rust-factor-library-v13`（方法论与 3 年基准见 `docs/modeling-playbook-and-benchmarks.md`）。线上 `main` 仍保持隔离，待新样本验证与重构收口后再决定切换。

## 已完成

- [x] 使用 `duckdb-neo` 读取 stock-cache 本地 DuckDB 和 Quack；prepared 缓存使用 Parquet schema 21，并校验价格基准和计算版本。
- [x] 接入个股多周期 CZSC、`stk_factor_pro`、Tushare `cyq_perf` / `cyq_chips`、大盘指数与申万二级行业上下文，以及 5 个 MA25 日/周位置因子，因子库升级至 `rust-factor-library-v13`。
- [x] 统一前复权价格口径，并按数据库证券身份映射去重，避免历史代码变更造成同一证券重复入样。
- [x] 删除旧策略实现及旧 THS 资金流、`index_ths_daily` 计算依赖；行业行情使用申万二级指数和本地行业资金流。
- [x] 完成 2023-02 至 2026-11-20 的 SCM 候选/因子补齐和可用性检查，基于规则退出标签完成滚动验证并发布 EOD 模型 `20261123T114344Z`。
- [x] 落地统一 Rust `market-regime`（双指数趋势 + TSP 4 维 0–100 环境分 + 4 阶段情绪周期 `launch/diffuse/climax/ebb`）与 `score_entry_policy` 情绪/水位/广度门控。
- [x] 落地短窗滚动重训流水线（`stock-select-ml train rolling`）、Rust `BatchPreprocessor` + `LinearRankModel`（`linear_json` 双端误差 `< 1e-15`）、自动跳过横截面零方差指数列及 schema 重复列去重。
- [x] 完成 PBM 3 年（2024–2026）与 SCM 3 年（2023–2026）滚动 OOF 与 AKQuant 对照实验，落地固定槽位资金管理（`--max-positions`），完成弱市专用模型与路由对照验证，并为 PBM 生产候选 `P2` 绑定 `G7_LaunchClimaxOnly` 门控。
- [x] 升级 `review-list`：终端表格顶部展示市场状态/情绪/门控摘要，第五列显示 `开仓 / 原分` 或 `原分 / 归一`，补齐 `run` 与缓存路径的股票名称/行业；管道 TSV 保持纯六列兼容。
- [x] 完成 `src/factors/b2_scoring.rs` 阶段一清理（移除零调用 verdict/watch 与死计算 `score_b2_volume_behavior`）、消除 `src/cache.rs` 6 条 `dead_code` 告警，并修复 `scripts/render_charts.py` 缺失 `six` 依赖。

## 近期

- [ ] 用校准结束日（`2026-11-30`）之后的新样本持续前推验证 PBM `P2 + G7 + Slot6` 与 SCM `C1 + G3b`（`v13` 重补数据后）的独立样本外表现。
- [ ] 为 B2 补齐 `v13` dataset → `train rolling` → AKQuant 固定槽位验证，并评估 `b2_scoring.rs` 阶段二（消融移除 `signal_type` 与 `adjust_b2_bottom_repair_macd_phase` 后彻底删除 `b2_scoring.rs`）。
- [ ] 构建统一的 `stock-select-ml dataset audit` 四层数据清洗体检 CLI。
- [ ] 如重新处理单日耗时增长，先按阶段记录数据加载、缓存读写、因子计算和推理的耗时与峰值内存，再决定优化点。

## 按变更需要推进

- [ ] 将 `db.rs` 的连接/参数绑定与 stock-cache 行情映射拆入私有子模块，保持加载接口集中。
- [ ] 新增缓存类型时再独立 Parquet 编解码；新增因子族时再拆数据库字段映射，避免只按文件长度拆出转发模块。
- [ ] 依据实际维护成本，把 `main.rs` 中的命令编排、图表执行和 HTML 报告逐步拆入私有模块。
- [ ] 收口 `ml/` 目录分层与命名语义债务（待新版短窗滚动流水线 `ml/training/pipeline.py` 完成真实实验验证并可替代旧轨后统一执行，当前阶段暂不做纯搬家重构）：
  - 现状：包级静态依赖无循环，但中微观存在 6 处分层/语义不清：① `ml/training/` 新旧双轨并存（`models/lgbm.py` 与 `lgbm_ranker.py`、`pipeline.py` 与 `train_lgbm_rank.py` 命名撞车），且 `training/labels.py`（收益解析工具）与 `dataset/labels.py`（标签构建）重名错义；② `ml/backtest/{score_gate,rule_exit,signal_bundle}.py` 作为跨训练/回测/线上共享契约，导致 `training` 和 `model_ops` 反向依赖 `backtest`；③ `ml/` 根目录平铺 8 个公共基础设施模块（`db/env/paths/dates/methods/parallelism/subprocesses/security_identity`），未收口到 `ml/core/`；④ `model_ops/native_parity.py`、`scoring/export_lgbm_scores.py` 等命名仍绑定旧 `lgbm/native` 语义，窄于多模型/预处理双端校验职责；⑤ `model_ops/promote.py`（812 行）过胖而 `model_ops/validate.py`（5 行）与 `tuning/configs.py`（7 行）为空壳转发；⑥ `tuning/`、`scoring/`、`diagnostics/controlled_rerank.py` 仍深度绑定旧版 `train_lgbm_rank.py`。
  - 收口方案：① 将旧版 `lgbm_ranker.py` / `train_lgbm_rank.py` / `trial_params.py` 迁入 `ml/training/legacy/` 或退役，重命名 `training/labels.py` 消除重名；② 将 `score_gate` / `rule_exit` / `signal_bundle` 上提到 `ml/contracts/` 或 `ml/policy/`；③ 根级公共工具收敛进 `ml/core/`，将 `promote.py` 的校验拆回 `validate.py`，`native_parity.py` 升级为 `parity.py`（保留兼容重导出）。
