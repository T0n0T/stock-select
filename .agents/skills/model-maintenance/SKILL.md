---
name: model-maintenance
description: Use when retraining, validating, exporting, promoting, rolling back, or inspecting stock-select model artifacts.
---

# Model Maintenance

本 skill 用于新 Rust CLI 仓库的模型维护。默认采用短窗滚动线性排序主轨，覆盖 b2/scm/pbm；生产 `run/review` 仍只走 Rust capability，不接入 Python predict。方法论、v13 三年基准和七条防退化铁律见 `docs/modeling-playbook-and-benchmarks.md`。

## 边界

- 默认发布目标来自当前仓库 `.env` 的 `STOCK_SELECT_RUNTIME_ROOT`，发布到 `<runtime>/models/<method>/`。
- 归档目录按 method 隔离，写入 `<runtime>/models/archive/<method>/<version>/`；不读取旧版共享 archive。
- dataset 默认从当前 `candidates/<date>.<method>.json` 构建样本集合，但训练因子必须来自 Rust 生成的 `<runtime>/factors/<artifact_key>.<method>/factors.json`；`--source select` 只用于回放线上 run/display 样本上下文。
- `diagnostics/ml/<method>/` 下的 dataset、score CSV、report 只用于训练、回测和维护，不进入 Rust 生产推理。
- 不打印 `.env`、数据库路径、token 的具体值。

## 快速流程

默认主轨是 `train rolling` + `linear_json` (`weights.json`) + `day_zscore`/`day_rank` + `exit_net_return`。使用 `selector=ortho_icir`、`max_features=24`、`target_transform=day_demean_winsor`，可选 `weighter=exp_decay|regime_similarity` 并显式给 `--half-life-days 40`；滚动窗口通常为 60 个交易日、步长 20 日、purge 4 日。绑定已验证门控后做 Python/Rust parity 和 promote dry-run，回测使用固定槽位 `--max-positions 6` 或 `9`。

基准配方：PBM 使用 P2 Ridge + G7（阻止 `diffuse,ebb`）+ Slot6；SCM 使用 S1 Ridge + G3b（`min_market_score=65`）+ Slot9。PBM 不放行退潮或扩散阶段，SCM 保持 65 分水位门槛。七条铁律包括小样本优先强正则线性模型、按日横截面标准化并过滤恒定指数列、市场状态用于样本加权和开仓门控、训练目标与真实退出对齐、极端退潮空仓、固定等权槽位、独立留出期只验不调。不得退回长窗 LightGBM 默认训练或无上限现金滚动蚂蚁仓。

Dataset 与滚动训练示例（PBM `P2` 用 `regime_similarity`；SCM `S1` 用 `--weighter exp_decay`）：

```bash
uv run stock-select-ml dataset build --method "$METHOD" --runtime-root "$STOCK_SELECT_RUNTIME_ROOT" \
  --source candidates --start-date "$TRAIN_START_DATE" --end-date "$TRAIN_END_DATE" \
  --include-market-regime --include-exit-labels \
  --export-market-parquet "diagnostics/ml/$METHOD/market_qfq.parquet"

uv run stock-select-ml train rolling --method "$METHOD" \
  --dataset "diagnostics/ml/$METHOD/rank_dataset.csv" \
  --output-dir "diagnostics/ml/$METHOD/model" --adapter ridge \
  --label-column exit_net_return --preprocess day_zscore \
  --selector ortho_icir --max-features 24 --target-transform day_demean_winsor \
  --weighter regime_similarity --half-life-days 40 --similarity-scale 1.5 \
  --regime-columns market_env_score,sentiment_seal_rate,sentiment_limit_up_ratio \
  --train-window-dates 60 --step-dates 20 --purge-gap 4
```

`dataset build` 也支持 `--exit-policy <JSON>` 和 `--exit-lookahead-days 120`。按策略实验需使用同口径回测，例如 `backtest run --signals <OOF_CSV> --market-data diagnostics/ml/$METHOD/market_qfq.parquet --daily-context diagnostics/ml/$METHOD/rank_dataset.csv --exit-policy <JSON> --max-positions 6 --blocked-sentiment-phases diffuse,ebb --output <JSON>`；SCM G3b 使用 `--min-market-score 65 --max-positions 9`。回测也可直接通过 `--score-policy diagnostics/ml/$METHOD/model/model_metadata.json` 加载绑定后的开仓策略。

模型校验与绑定：

```bash
uv run stock-select-ml model bind-policy "diagnostics/ml/$METHOD/model" \
  --method "$METHOD" --calibration-end-date "$CALIBRATION_END_DATE" \
  --status validated --top-n 3 --blocked-sentiment-phases diffuse,ebb
uv run stock-select-ml model parity --allow-non-native --dataset "diagnostics/ml/$METHOD/rank_dataset.csv" \
  --binary target/release/stock-select-rs --sample-size 120 \
  --output "diagnostics/ml/$METHOD/model/native_parity_report.json" "diagnostics/ml/$METHOD/model"
uv run stock-select-ml model dry-run-promote --method "$METHOD" --require-report "diagnostics/ml/$METHOD/model"
```

SCM G3b 的绑定参数将情绪参数替换为 `--min-market-score 65`。独立留出样本从校准截止日之后开始，并始终将状态标为只验不调。

先检查工作区：

```bash
git status --short --branch
```

每次训练都要按当前实验目标显式设置 EOD 窗口，不要从上一次实验推断默认起止日期。运行后以模型 metadata 中的实际训练日期为准。重训前补齐窗口内缺失的 EOD candidates；脚本从 `.env`/环境读取 `DUCKDB_PATH` 和 `STOCK_SELECT_RUNTIME_ROOT`，命令行不携带数据库路径或 token：

```bash
METHOD=b2
TRAIN_START_DATE=<本次训练起始日期>
TRAIN_END_DATE=<本次训练结束日期>

uv run stock-select-ml backfill candidates \
  --method "$METHOD" \
  --start-date "$TRAIN_START_DATE" \
  --end-date "$TRAIN_END_DATE" \
  --workers 8
```

缺少 factor artifact 时，先为对应日期运行：

```bash
stock-select-rs screen \
  --method "$METHOD" \
  --pick-date <YYYY-MM-DD> \
  --export-factors
```

如需先确认会执行哪些日期：

```bash
uv run stock-select-ml backfill candidates \
  --method "$METHOD" \
  --start-date "$TRAIN_START_DATE" \
  --end-date "$TRAIN_END_DATE" \
  --workers 8 \
  --dry-run
```

### 兼容/旧版 LightGBM 对照轨道（非默认）

仅在用户要求 LightGBM 对照或维护旧模型时使用以下 `tune lgbm-rank` / `train lgbm-rank` / `score export-lgbm` 流程。`score export-lgbm` 不可用于 `linear_json` 模型。默认训练主轨仍是前述 `train rolling`。

旧轨道使用 Optuna 自动调参并输出 trial report。除非用户明确要求 RF/随机森林诊断、RF 阈值门禁或 RF 因子选择，训练命令必须传 `--skip-rf-diagnostics`：

```bash
uv run stock-select-ml tune lgbm-rank \
  --method "$METHOD" \
  --dataset "diagnostics/ml/$METHOD/rank_dataset.csv" \
  --output-root "diagnostics/ml/$METHOD/tuning/optuna-<run-id>" \
  --strategy optuna \
  --max-trials 12 \
  --num-threads 8 \
  --rolling-folds 5 \
  --rolling-train-dates 120 \
  --rolling-test-dates 20 \
  --skip-rf-diagnostics
```

默认先跑一轮不带因子裁剪的 Optuna baseline。随后由 agent 根据 method、schema、特征覆盖、领域含义和 baseline 指标自行决定是否做领域知识裁剪；用户未指定裁剪口径时，不要停下来问。裁剪不使用 RF feature selection 作为默认手段，且必须记录保留/剔除的因子组和理由。若当前 CLI 不支持自定义裁剪后的 Optuna 搜索，只使用已有 `feature_set`/config 能力做粗粒度裁剪，并在汇报中说明限制。

在旧版 LightGBM 对照轨道中，用户要求调参且没有明确要求“只跑一次”时，执行受限 Optuna 搜索：最多 12 组 trial，逐个读取 report 比较 rolling 指标。样本不足、label 覆盖不足、关键指标明显劣化或连续多组没有改善时停止；选择候选后只做 export 和 promote dry-run，不自动发布。

训练结束必须向用户汇报模型效果，不只说“训练成功”。汇报至少包含 dataset 覆盖质量、每个 trial 的 rolling 指标、最佳 trial 参数、是否跳过 RF 诊断、因子裁剪决策、top features、是否建议发布、promote dry-run 结果和剩余风险；字段清单见 reference。

导出 score CSV 和候选模型产物：

```bash
uv run stock-select-ml score export-lgbm \
  --method "$METHOD" \
  --model-output-dir "diagnostics/ml/$METHOD/model"
```

若 `--model-output-dir` 指向 `diagnostics/ml/$METHOD/tuning/<trial>`，默认 feature manifest、score CSV 和 summary 都跟随该 trial 目录，dataset 仍来自 `diagnostics/ml/$METHOD/rank_dataset.csv`。

发布前先看 dataset summary 和训练 report。短窗口试训即使能成功训练，只要样本日期少、label 覆盖不足，或 `top3_ret3_le_0_rate` 明显偏高，就只保留为 diagnostics，不发布。

发布前 dry-run：

```bash
uv run stock-select-ml model dry-run-promote "diagnostics/ml/$METHOD/model" \
  --method "$METHOD" \
  --require-report
```

发布和回滚：

```bash
uv run stock-select-ml model promote "diagnostics/ml/$METHOD/model" \
  --method "$METHOD" \
  --require-report

uv run stock-select-ml model rollback <archive-version> \
  --method "$METHOD"

uv run stock-select-ml model status --method "$METHOD"
uv run stock-select-ml model archives --method "$METHOD"
```

用户明确要求按当前持仓/退出规则优化组合收益时，使用 `--strategy optuna --objective akquant --market-data <OHLCV>`，参见 `docs/model.md` 的“以 AKQuant 组合净收益调参”。默认固定持有期标签；传入 `--exit-policy <JSON>` 时使用共享规则退出及 `rank_label_exit`，训练按实际退出日期隔离，未退出样本不填零。先保留全部适用特征，以开发区间滚动样本外 AKQuant 净收益作为唯一搜索目标，最多 12 trial、连续 4 次不改善即停止，末段留出期不参与选择。后续特征消融固定最佳参数，训练窗口对照必须固定同一组 OOF 日期。最后只导出已训练模型的留出信号和执行 promote dry-run；不要另跑会重新训练的 score export 命令覆盖本次模型或信号。汇报开发区间与留出期的净收益/回撤，规则目标使用 `exit_net_return` 指标，并区分标签胜率和组合收益。

## 验证

连续收益对照使用 `--learning-task return-regression`，同时要求 `--objective akquant --exit-policy <JSON>`。目标为 `exit_net_return`，保留负数和小数，Optuna 搜索 L2/L1 损失。对照时固定此前选定的特征、训练窗口、OOF 日期和交易策略；不得用最终模型的类别水平回填早期训练折。分数单位为收益百分点，未经独立收益校准不视为可靠预期收益，也不据此自动设置开仓阈值。导出候选后只做 promote dry-run，完整汇报见 reference。

### 收益校准与动作门控

当用户要求把模型分数用于开仓决策，或要求使用 AKQuant 退出收益做校准时，在模型比较之后增加以下步骤：

1. 用与回测完全相同的 `--exit-policy` 生成 `exit_net_return`。只使用已经实际退出且标签完整的样本；右删失、不可交易和没有入场日的样本不参与阈值拟合，不能把它们填成零收益。
2. 在每日候选内按实际退出净收益分位生成三类动作标签：最低分位为 `discard`（丢弃），中间分位为 `observe`（观察），最高分位为 `open`（开仓）。分位边界、退出规则、手续费、样本日期和成熟标签过滤条件都写入校准产物。
3. 用 OOF 模型分数搜索两个分数阈值：`discard_below_score` 和 `open_min_score`，保持 `discard <= observe <= open`，并保留三类动作。默认以三分类 macro-F1 为主目标、准确率为次目标；`open` 还必须满足既定的每日排名和环境条件（例如 `Top3` 与有效市场环境）。
4. 阈值只能在开发 OOF 或训练折内拟合，然后固定应用到独立留出期。若阈值拟合和效果评估使用同一 OOF 区间，必须标记为“研究性校准”，不能当作无偏泛化结果，也不能据此自动发布或设置生产阈值。
5. 固定阈值后再做一次“只放行 `open` 票”的研究性回测：`observe` 和 `discard` 票都不进入组合，交易数量不足 `TopN` 时不使用观察票补位；资金比例、次日开盘、T+1、手续费和 AKQuant 退出状态机必须与基线相同。报告组合净收益、最大回撤、成交/平仓笔数、期末持仓和动作数量，并与未门控的全票基线并列。
6. 校准不修改模型文件和训练标签。校准阈值、动作混淆矩阵、拟合/评估日期、是否复用 OOF、只放行 `open` 的回测结果均保存到 diagnostics；不能只在最终模型上拟合阈值后再宣称经过验证。

具体标签映射、阈值搜索、校准产物字段和 open-only 回测要求见 `references/model-maintenance.md` 的“收益校准与 open-only 研究回测”。

```bash
python -m unittest tests/test_candidate_backfill.py tests/test_rank_dataset.py tests/test_rolling_training_pipeline.py tests/test_bind_policy.py tests/test_rule_backtest.py tests/test_lgbm_model_promotion.py tests/test_ml_architecture.py
python -m py_compile $(find ml -name '*.py' -print)
cargo fmt --check
cargo test --quiet
```

更多目录和产物约定见 `references/model-maintenance.md`。
