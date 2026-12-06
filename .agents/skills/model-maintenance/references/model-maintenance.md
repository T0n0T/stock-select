# Model Maintenance Reference

> 本 reference 中的 LightGBM 命令属于兼容/旧版 LightGBM 对照轨道（非默认）。默认工作流为短窗滚动线性排序，使用 `train rolling`、`linear_json` 的 `weights.json`、`day_zscore`/`day_rank`、`exit_net_return`、绑定 `score_entry_policy`、固定槽位和 Python/Rust parity。不要对 `linear_json` 模型运行 `score export-lgbm`。

## 默认短窗滚动线性主轨

先读 `docs/modeling-playbook-and-benchmarks.md` 的 v13 基准与七条防退化铁律。常规滚动配置为 60 个训练候选日、20 日步长和 4 日 purge，使用 `ortho_icir` 至多 24 个特征、`day_demean_winsor` 目标变换和 40 日半衰期样本权重。目标必须为 `exit_net_return`，状态上下文用于样本加权和开仓门控，不直接作为线性横截面特征。

- PBM 默认基准为 `P2 + G7 + Slot6`，即 Ridge、`blocked_sentiment_phases=diffuse,ebb`、`--max-positions 6`。
- SCM 默认基准为 `S1 + G3b + Slot9`，即 Ridge、`min_market_score=65`、`--max-positions 9`。
- 固定槽位避免无上限现金滚动形成蚂蚁仓。新模型和门控必须保留校准截止日之后的独立前推期，只验不调。
- 小样本优先强正则线性模型；逐日横截面标准化并过滤日内恒定指数列；训练目标与真实退出规则一致；极端 `ebb` 空仓；parity 通过后再 dry-run promote。不得把旧长窗 LightGBM 或现金滚动当作默认流程。

构建市场状态与规则退出标签：

```bash
uv run stock-select-ml dataset build --method "$METHOD" --runtime-root "$STOCK_SELECT_RUNTIME_ROOT" \
  --source candidates --start-date "$TRAIN_START_DATE" --end-date "$TRAIN_END_DATE" \
  --include-market-regime --include-exit-labels \
  --export-market-parquet "diagnostics/ml/$METHOD/market_qfq.parquet"
```

可选 `--exit-policy <JSON>` 与 `--exit-lookahead-days 120`。训练使用 `stock-select-ml train rolling --method "$METHOD" --dataset diagnostics/ml/$METHOD/rank_dataset.csv --output-dir diagnostics/ml/$METHOD/model --adapter ridge --label-column exit_net_return --preprocess day_zscore --selector ortho_icir --max-features 24 --target-transform day_demean_winsor --weighter regime_similarity --half-life-days 40 --similarity-scale 1.5 --regime-columns market_env_score,sentiment_seal_rate,sentiment_limit_up_ratio --train-window-dates 60 --step-dates 20 --purge-gap 4`（SCM `S1` 改用 `--weighter exp_decay --half-life-days 40`）。适配器可选 `ridge|icir|huber|lgbm_shallow`，预处理可选 `day_zscore|day_rank`，权重可选 `exp_decay|regime_similarity`。

绑定策略、验算并检查发布结构：

```bash
uv run stock-select-ml model bind-policy "diagnostics/ml/$METHOD/model" \
  --method "$METHOD" --calibration-end-date "$CALIBRATION_END_DATE" \
  --status validated --top-n 3 --blocked-sentiment-phases diffuse,ebb
uv run stock-select-ml model parity --allow-non-native --dataset "diagnostics/ml/$METHOD/rank_dataset.csv" \
  --binary target/release/stock-select-rs --sample-size 120 \
  --output "diagnostics/ml/$METHOD/model/native_parity_report.json" "diagnostics/ml/$METHOD/model"
uv run stock-select-ml model dry-run-promote --method "$METHOD" --require-report "diagnostics/ml/$METHOD/model"
```

SCM G3b 绑定时用 `--min-market-score 65` 替代情绪阶段参数。研究回测运行 `stock-select-ml backtest run`，指定 `--signals`、`--market-data`、`--daily-context`、`--exit-policy`、`--score-policy`、`--output`，并按基准固定 `--max-positions 6` 或 `9`。门控参数可直接传 `--blocked-sentiment-phases diffuse,ebb` 或 `--min-market-score 65`。

## 当前目录约定

训练维护产物：

```text
<runtime>/candidates/<date>.<method>.json
diagnostics/ml/<method>/rank_dataset.csv
diagnostics/ml/<method>/rank_dataset_summary.json
diagnostics/ml/<method>/market_qfq.parquet           # --export-market-parquet 产出
diagnostics/ml/<method>/model/weights.json           # 默认 linear_json 模型
diagnostics/ml/<method>/model/model_metadata.json
diagnostics/ml/<method>/model/rolling_report.json    # train rolling 产出
diagnostics/ml/<method>/model/oof_signals.csv        # train rolling 产出
diagnostics/ml/<method>/model/native_parity_report.json
diagnostics/ml/<method>/model/model.txt              # 仅旧版 LightGBM 对照轨道
diagnostics/ml/<method>/model/lgbm_rank_report*.json # 仅旧版 LightGBM 对照轨道
diagnostics/ml/<method>/model/lgbm_rank_report*.md   # 仅旧版 LightGBM 对照轨道
diagnostics/ml/<method>/model/rf_feature_diagnostics.json  # 仅用户要求 RF 诊断时
diagnostics/ml/<method>/model/rf_feature_diagnostics.md    # 仅用户要求 RF 诊断时
diagnostics/ml/<method>/lgbm_scores.csv              # 仅旧版 LightGBM 对照轨道
diagnostics/ml/<method>/lgbm_scores_summary.json     # 仅旧版 LightGBM 对照轨道
```

发布产物：

```text
<runtime>/models/<method>/weights.json               # 或旧版 model.txt
<runtime>/models/<method>/model_metadata.json
<runtime>/models/<method>/model_card.json
<runtime>/models/archive/<method>/<version>/
<runtime>/models/archive/<method>/rollback-current-<version>/
```

`stock-select-ml model` 默认从当前目录 `.env` 读取：

```text
STOCK_SELECT_RUNTIME_ROOT=<runtime>
```

未传 `--target-dir` 时发布到 `<runtime>/models/<method>/`。没有 `.env` runtime 且未传 `--runtime-root` 时应失败，避免误发布到旧默认目录。

统一入口 Python CLI：

```bash
uv run stock-select-ml model status --method "$METHOD"
uv run stock-select-ml model archives --method "$METHOD"
uv run stock-select-ml model dry-run-promote <candidate_dir> --method "$METHOD"
uv run stock-select-ml model promote <candidate_dir> --method "$METHOD"
uv run stock-select-ml model rollback <archive_version> --method "$METHOD"
```

其中：

- `status` 读取当前激活模型摘要
- `archives` 列出 `<runtime>/models/archive/<method>/` 下可切换的历史模型；不读取旧版共享 archive
- `rollback` 从 `<runtime>/models/archive/<method>/` 切换到指定归档版本

## 历史 Candidate 补齐

重训默认入口是 EOD candidate artifact。每次实验应显式设置训练窗口并记录在模型 metadata 中，不从上一次实验或脚本默认值推断日期。若本次窗口缺少 `<runtime>/candidates/<date>.<method>.json`，先运行：

```bash
uv run stock-select-ml backfill candidates \
  --method "$METHOD" \
  --start-date "$TRAIN_START_DATE" \
  --end-date "$TRAIN_END_DATE" \
  --workers 8
```

脚本从 DuckDB `stock_stk_factor_pro` 查询交易日，并发执行：

```text
stock-select-rs screen --method <method> --pick-date <date> --runtime-root <runtime>
```

关键约定：

- 默认跳过已有 `<date>.<method>.json`；`<date>.intraday.<method>.json` 不算 EOD 训练样本。
- `--dry-run` 只打印将执行的 screen 命令，不调用真实 CLI。
- `--recompute` 会强制每个 screen 重新读取数据源，不复用已有 prepared cache。
- `--workers` 控制并发 screen 数；执行模型训练、候选补齐、因子补齐前先查看机器可用核心数，并发通常使用 4～8，最多 8；用户指定更低并发或机器负载不允许时可降低。
- 脚本从 `.env`、shell 环境或 CLI 参数读取 `DUCKDB_PATH`，但不会把数据库路径或 token 放到 screen 命令行。
- CLI 默认 `--method b2`；后续其他 method 接入 `screen` 后复用同一个 `stock-select-ml backfill candidates --method <method>`，不新增 method 专属补数据脚本。

## Dataset 输入

`stock-select-ml dataset build` 默认读取当前 candidate artifact：

```text
<runtime>/candidates/<date>.<method>.json
```

脚本用候选代码作为训练样本，用数据库行情只补前向收益 label；训练因子统一读取 Rust 生成的 runtime factor artifact：

```text
<runtime>/factors/<artifact_key>.<method>/factors.json
<runtime>/factors/<artifact_key>.<method>/manifest.json
```

`candidate` 和 `select` source 都从这个目录装载因子，避免 Python 重复实现 MA、ZX、MACD、异常放量等自实现因子。缺少 factor artifact 时不要硬训，先运行 `stock-select-rs screen --method <method> --pick-date <date> --export-factors` 补齐；`run` 也会在 select 前写同一份 runtime factor artifact。

如果要回放线上实际 `run` 时的特征快照，可显式传 `--source select`，读取：

```text
<runtime>/select/<date>.<method>/run.json
<runtime>/select/<date>.<method>/display.json
```

`select` 模式用于 diagnostics，不是重训默认入口。`model_score/model_rank` 不会作为训练特征；`select/<key>/factors.json` 是本次运行的因子快照；dataset 从 `factors/<key>.<method>/` 读取带版本校验的因子产物。

大区间重训示例：

```bash
uv run stock-select-ml dataset build \
  --method "$METHOD" \
  --runtime-root "$STOCK_SELECT_RUNTIME_ROOT" \
  --source candidates \
  --start-date "$TRAIN_START_DATE" \
  --end-date "$TRAIN_END_DATE" \
  --output-dir "diagnostics/ml/$METHOD"
```

构建后先检查 `rank_dataset_summary.json`：

- `rows` 和 `date_count` 要覆盖目标训练窗口，不能只剩很短试训窗口。
- `ret3`、`ret5` label 覆盖率要足够；越靠近窗口末尾，前向 label 缺失越正常。
- `missing_price_row_count` 异常升高时，先查 candidate code 与行情表覆盖，不进入训练调参。

## 训练调参与发布判断

旧版 LightGBM 对照轨道规则：用户要求调参时，若没有明确说“只跑一次”，就执行受限 Optuna 搜索。不要做无上限搜索，不要自动发布。

RF/随机森林诊断是 opt-in：除非用户明确要求“RF 诊断/随机森林诊断/RF 因子选择/RF 阈值门禁”，训练和调参命令必须传 `--skip-rf-diagnostics`。不要因为 `stock-select-ml train lgbm-rank` 的 CLI 默认会跑 RF 就保留它。RF 诊断只用于额外解释或门禁，不进入生产推理，也不替代 promote dry-run。

默认先跑不带因子裁剪的 Optuna baseline：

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
  --skip-rf-diagnostics \
  --visualize
```

Optuna 默认搜索空间覆盖：

```text
feature_set: raw_numeric, raw_plus_signal, raw_plus_signal_macd
label_column: rank_label_3d, rank_label_5d
num_leaves: 5, 9, 15
min_data_in_leaf: 30, 60, 120, 240
categorical_encoding: one_hot, native
boosting_type: gbdt, dart
num_boost_round, learning_rate, bagging_fraction, feature_fraction, lambda_l1/lambda_l2 等
```

领域知识因子裁剪规则：

- baseline 必须先保留所有当前 feature_set 能覆盖的候选因子，不用 RF feature selection。
- baseline 后由 agent 自行决定是否裁剪；用户未指定裁剪口径时不要停下来问。
- 裁剪优先按 method 与业务含义分组：公共价量/均线/箱体、市场环境、申万行业、资金流、筹码分布、method 专属语义因子等。
- 优先剔除明显不适用于当前 method、覆盖率极低、信息泄露风险高、review-only、重复派生过强或线上实时不可稳定计算的因子。
- 不用 RF 重要性作为默认裁剪依据；若用户明确要求 RF 裁剪，才使用 `--rf-feature-selection` 或 RF 诊断结果。
- 若当前 CLI 只支持 `feature_set` 粗粒度选择而不支持自定义 feature manifest 的 Optuna 搜索，则用 `raw_numeric` / `raw_plus_signal` / `raw_plus_signal_macd` 表达裁剪，并在汇报中说明限制。
- 每次裁剪 trial 必须记录：保留因子组、剔除因子组、理由、与 baseline 的 rolling 指标对比。

Optuna 不可用或用户明确要求小网格时，才使用小网格 fallback；推荐顺序：

```text
1. raw_numeric + rank_label_3d + leaves=9  + min_leaf=120
2. raw_numeric + rank_label_3d + leaves=5  + min_leaf=120
3. raw_numeric + rank_label_3d + leaves=15 + min_leaf=120
4. raw_numeric + rank_label_3d + leaves=9  + min_leaf=60
5. raw_numeric + rank_label_3d + leaves=9  + min_leaf=240
6. raw_plus_signal + rank_label_3d + leaves=9 + min_leaf=120
7. raw_plus_signal_macd + rank_label_3d + leaves=9 + min_leaf=120
8. raw_numeric + rank_label_5d + leaves=9 + min_leaf=120
```

样本量充足且前 8 组有可用改善时，再扩展到最多 12 组；否则停止并总结数据缺口。小网格 fallback 每组写到独立目录，且默认也跳过 RF 诊断，例如：

```bash
uv run stock-select-ml train lgbm-rank \
  --method "$METHOD" \
  --dataset "diagnostics/ml/$METHOD/rank_dataset.csv" \
  --output-dir "diagnostics/ml/$METHOD/tuning/trial-001" \
  --feature-set raw_numeric \
  --label-column rank_label_3d \
  --num-leaves 9 \
  --min-data-in-leaf 120 \
  --num-boost-round 60 \
  --learning-rate 0.05 \
  --num-threads 8 \
  --rolling-folds 5 \
  --rolling-train-dates 120 \
  --rolling-test-dates 20 \
  --skip-rf-diagnostics
```

只有用户明确要求 RF 诊断时，每个 trial 才先运行随机森林因子诊断，再训练 LightGBM。诊断使用同一份 feature set、one-hot levels、时间切分和 label，输出：

```text
rf_feature_diagnostics.json
rf_feature_diagnostics.md
```

启用 RF 时，LightGBM report 会写入 `rf_diagnostics` 摘要。只有显式配置 `--rf-min-oob-score` 或 `--rf-min-test-rank-ic-ret3` 时，`rf_diagnostics.status=failed_threshold` 才会阻止 LightGBM 训练。默认训练没有 RF 产物，汇报写明 `rf_diagnostics=skipped_by_default`。

分类特征编码：

- 训练默认使用 `one_hot`；模型元数据必须显式声明 `categorical_encoding`，不接受缺失该字段的模型。
- LightGBM 原生分类试验传 `--categorical-encoding native`。
- `native` 模式下，`feature_manifest.json`、`model_metadata.json` 和 report 都会写入 `categorical_encoding=native`；`model_metadata.json` 必须包含 `categorical_code_maps`。
- Rust runtime 使用 `categorical_code_maps` 把分类值映射成 LightGBM 原生分类整数 code，未知或缺失分类值映射为 `-1`。
- native 模型发布前必须跑 Python/Rust parity 测试和 `stock-select-ml model dry-run-promote --require-report`。

`stock-select-ml train lgbm-rank` 主训练路径应直接在 `output_dir` 写出：

```text
feature_manifest.json
model.txt
model_metadata.json
lgbm_rank_report*.json
lgbm_rank_report*.md
rf_feature_diagnostics.json
rf_feature_diagnostics.md
```

其中 `rf_feature_diagnostics.*` 仅在用户明确要求 RF 诊断时出现。

这样 rolling trial 目录可以直接拿去做 `stock-select-ml model dry-run-promote`；`stock-select-ml score export-lgbm` 只在需要补特定 score window 或额外 score CSV 时再跑。传入 `--model-output-dir diagnostics/ml/<method>/tuning/<trial>` 时，默认读取同一 trial 下的 `feature_manifest.json`，并把 `lgbm_scores.csv`、`lgbm_scores_summary.json` 写回该 trial 目录，dataset 仍来自 `diagnostics/ml/<method>/rank_dataset.csv`。

训练 report 至少检查：

- `rank_ic_ret3`
- `top3_ret3_positive_rate`
- `top3_ret3_le_0_rate`
- `top3_ret3_ge_5_rate`

若启用了随机森林因子诊断，至少检查：

- `rf_diagnostics.status`
- `rf_diagnostics.oob_score`
- `rf_diagnostics.metrics.test.rank_ic_ret3`
- `rf_diagnostics.top_features`
- `rf_diagnostics.low_importance_feature_count`

若未启用 RF，检查并汇报：

- `rf_diagnostics=skipped_by_default`
- `factor_pruning.baseline_no_pruning=true`
- `factor_pruning.domain_pruning_decision`
- 裁剪前后 rolling 指标对比（如执行了裁剪）

候选选择优先级：

1. rolling `top3_ret3_le_0_rate` 更低。
2. rolling `top3_ret3_positive_rate` 更高。
3. rolling `top3_ret3_ge_5_rate` 和 `rank_ic_ret3` 更高。
4. 3 日目标接近时再看 `top3_ret5_ge_5_rate` 和 `rank_ic_ret5`。
5. 指标接近时选择更简单模型：更少 categorical、更小 `num_leaves`、更大的 `min_data_in_leaf`。

停止条件：

- dataset `date_count` 太少，或 `ret3`/`ret5` label 覆盖不足。
- `missing_price_row_count` 异常，说明候选与行情数据不一致。
- rolling fold 数不足，或 walk-forward split 无法构建。
- 用户明确启用 RF 阈值且 `rf_diagnostics.status=failed_threshold`。
- 连续 4 组 trial 没有改善。
- top3 非正收益比例明显偏高，或 rolling 指标整体不可接受。

短窗口试训、样本日期少或 `top3_ret3_le_0_rate` 明显偏高时，不发布；只把 report、score CSV 和模型候选保留在 `diagnostics/ml/<method>/` 用于定位。

选出候选 trial 后执行：

```bash
uv run stock-select-ml score export-lgbm \
  --method "$METHOD" \
  --model-output-dir "diagnostics/ml/$METHOD/tuning/<winning-trial>"

uv run stock-select-ml model dry-run-promote "diagnostics/ml/$METHOD/tuning/<winning-trial>" \
  --method "$METHOD" \
  --require-report
```

发布和归档查看也走同一 CLI：

```bash
uv run stock-select-ml model promote "diagnostics/ml/$METHOD/tuning/<winning-trial>" --method "$METHOD" --require-report
uv run stock-select-ml model archives --method "$METHOD"
uv run stock-select-ml model rollback <archive-version> --method "$METHOD"
```

只有用户明确确认发布时，才去掉 `--dry-run`。

## AKQuant 组合收益调参

若用户指定持仓规则并要求以回测收益调参，使用 `--objective akquant --strategy optuna`，具体参数见 `docs/model.md`。该路径以开发区间滚动 OOF 的 AKQuant 扣费组合净收益选 trial，默认固定相应持有期标签；传入 `--exit-policy <JSON>` 时目标改为 `rank_label_exit`，标签与执行共用退出状态机，按实际退出日隔离训练样本，预测不按未来标签完整性删股。规则目标检查 `top3_exit_net_return_*` 和 `rank_ic_exit_net_return`，并报告年初 MA25 历史不足、未退出样本数量及最低佣金近似。

Optuna baseline 保留全部适用因子，最多 12 组、连续 4 组不改善停止；消融固定最佳模型参数，比较训练窗口时固定相同的 OOF 日期，记录实际训练日期数和被剔除的跨期标签。末段留出结果只用于最终检验，不能重排 trial；已观察过的留出区间应明确标记为探索性检验。汇报基线、最佳 trial 的 OOF 和留出净收益/回撤，以及各自的标签指标。该路径已导出最终模型和留出信号 CSV，无需再执行会重训的通用 `score export-lgbm`。promote dry-run 通过只表示结构合法，收益不达标则明确建议不发布。

## 收益校准与 open-only 研究回测

收益模型输出的是连续分数，不能直接把分数当作生产仓位或开仓概率。需要把分数转换为 `discard`（丢弃）、`observe`（观察）和 `open`（开仓）时，使用同一套 AKQuant 退出状态机产生的实际 `exit_net_return` 做动作校准，并把校准和回测分开记录。

### 校准数据和动作标签

校准输入至少包含 `date`、`code`、`model_score`、每日横截面排名、`env` 和 `exit_net_return`。按日期在全部已评分候选上计算排名；没有有限实际退出收益的候选可以保留在排名分母中，但必须从阈值拟合样本中排除。只允许使用：

- `exit_label_status=closed` 且 `exit_date` 已早于当前训练折或校准截止日的样本；
- 与目标回测相同的退出规则、行情截止日和手续费配置；
- 不重复利用尚未成熟的右删失标签，也不把缺失收益回填为 0。

在每个交易日的成熟候选横截面内，对 `exit_net_return` 做四分位标记，并映射为三类动作：

| 退出收益分位 | 动作 | 代码值 |
|---|---|---|
| 第 0 分位 | 丢弃 | `discard` |
| 第 1、2 分位 | 观察 | `observe` |
| 第 3 分位 | 开仓 | `open` |

分位数只是默认口径；如果用户指定了绝对收益阈值或业务分层，必须在产物中记录实际边界，不能把自定义阈值伪装成四分位标签。

### 阈值拟合

在模型分数上搜索两个单调阈值：

```text
score < discard_below_score             -> discard
discard_below_score <= score < open_min_score -> observe
score >= open_min_score                 -> open
```

搜索时要求 `discard_below_score <= open_min_score`，并且三类预测动作都不能为空。默认优化三分类 `macro-F1`，以准确率作为次级排序；若动作门控还要求每日 `TopN` 和市场环境，则只有 `rank <= TopN` 且 `env ∈ {weak, neutral, strong}` 的候选才有资格被判为 `open`，其余候选最多判为 `observe`。校准产物至少记录：

```text
model_id
label_column=exit_net_return
exit_policy_path/hash
calibration_start_date / calibration_end_date
mature_label_filter
return_quantile_boundaries
top_n
thresholds.discard_below_score
thresholds.open_min_score
objective
action_counts / label_counts / confusion_matrix
fit_date_range / evaluation_date_range
same_oof_used_for_fit_and_evaluation
```

阈值应在每个训练折的可用成熟训练标签上拟合，再固定应用到该折验证日，或在开发 OOF 上拟合后固定应用到未参与拟合的留出期。若为了诊断而在同一批 OOF 上拟合并评估，报告必须明确写出 `same_oof_used_for_fit_and_evaluation=true`，结果只能作为研究性分析，不得作为无偏验证、生产开仓阈值或发布依据。

### 只放行 `open` 的研究性回测

完成动作校准后，再基于固定阈值生成一份 gated signal：只保留预测动作为 `open` 的候选，`observe` 和 `discard` 一律不进组合；每日 `open` 候选少于 `TopN` 时不使用观察票补足。gated 回测必须复用未门控基线的：

- 候选日期、模型分数和每日排序；
- `TopN`、资金配置、次日开盘买入和 T+1；
- 手续费、滑点近似和 AKQuant 退出状态机；
- 行情估值截止日和未成熟持仓处理。

同时输出未门控基线与 gated 结果的组合净收益、最大回撤、已平仓/成交笔数、期末持仓、动作数量和每笔退出收益统计。推荐产物布局为：

```text
diagnostics/ml/<method>/<run-id>/calibration/<model>.json
diagnostics/ml/<method>/<run-id>/backtests/<model>.json
diagnostics/ml/<method>/<run-id>/backtests/gated_<model>.json
```

gated 结果的用途是检查动作门控是否改变组合风险和交易密度，不能因同一 OOF 上的校准结果较好就自动替换全票模型或发布。训练汇报中应单列：

```text
action_calibration:
  thresholds
  label_counts / action_counts
  macro_f1 / accuracy
  fit_date_range / evaluation_date_range
  same_oof_used_for_fit_and_evaluation
gated_open_only_backtest:
  portfolio_return
  max_drawdown
  closed_trade_count
  open_position_count
  open_candidate_count
  comparison_to_ungated_baseline
  research_only: true
```

## 训练完成汇报

规则退出的连续收益对照追加 `--learning-task return-regression`；LightGBM 使用 `exit_net_return` 有符号浮点标签，搜索 L2/L1 损失，最终仍按 AKQuant 开发区间 OOF 组合净收益选择。报告应比较同参数排序/L2/L1 控制组与受限调参候选，并固定特征、窗口和 OOF 日期。收益分数需检查偏差、误差和分组实得收益，未校准前不进入仓位决策。已观察的留出区间只标记探索性检验，不据此重排候选。

训练、重训或调参结束后，必须给出模型效果摘要。不要只说命令成功；即使命令失败，也要说明停在哪一步和可恢复的下一步。汇报时不要打印 `.env`、数据库路径、token 的具体值。

至少包含：

```text
dataset:
  row_count
  date_count
  symbol_count
  env_counts
  label_non_null_counts
  missing_price_row_count

best_trial:
  output_dir
  feature_set
  label_column
  train_mode
  feature_count
  num_leaves
  min_data_in_leaf
  num_boost_round
  learning_rate

rolling_summary:
  fold_count
  train_date_count
  test_date_count
  test_avg.top3_ret3_positive_rate
  test_avg.top3_ret3_ge_5_rate
  test_avg.top3_ret3_le_0_rate
  test_avg.rank_ic_ret3
  test_avg.top3_ret5_ge_5_rate
  test_avg.rank_ic_ret5

diagnostics:
  rf_diagnostics: skipped_by_default | enabled
  rf_diagnostics.status                 # 仅启用 RF 时
  rf_diagnostics.oob_score              # 仅启用 RF 时
  rf_diagnostics.metrics.test.rank_ic_ret3  # 仅启用 RF 时
  factor_pruning.baseline_no_pruning
  factor_pruning.domain_pruning_decision
  factor_pruning.kept_groups
  factor_pruning.dropped_groups
  factor_pruning.reasoning
  factor_pruning.metric_delta_if_any
  top_features
  by_env weak/neutral/strong if present
  by_month weak months if present
  promote_dry_run status
  publish_recommendation
  remaining_risks
```

推荐汇报格式：

```text
训练结果：建议发布/不建议发布/需要补数据后重训

数据覆盖：
- rows=...
- date_count=...
- label_non_null_counts=...
- missing_price_row_count=...

最佳 trial：
- path=...
- feature_set=...
- label_column=...
- params=...

Rolling 平均：
- top3_ret3_positive_rate=...
- top3_ret3_ge_5_rate=...
- top3_ret3_le_0_rate=...
- rank_ic_ret3=...
- top3_ret5_ge_5_rate=...
- rank_ic_ret5=...

RF 诊断与因子裁剪：
- rf_diagnostics=skipped_by_default / enabled
- baseline_no_pruning=...
- domain_pruning_decision=不裁剪/裁剪/仅粗粒度 feature_set 裁剪
- kept_groups=...
- dropped_groups=...
- reasoning=...
- metric_delta=...

解释与风险：
- top_features=...
- by_env/by_month 弱点=...
- dry-run=...
- 剩余风险=...
```

## Metadata Contract

Rust runtime 必需字段：

```text
numeric_columns
categorical_columns
categorical_levels
feature_names
```

发布校验还要求：

```text
label_column
train_start
train_end
score_start
score_end
model_params
```

`feature_names` 必须等于 Rust 根据 metadata 展开的顺序：先 `numeric_columns`，再按 `categorical_columns` 和 `categorical_levels` 展开为 `<column>=<level>`。

## 禁止事项

- 不把 Python predict 接入 `stock-select-rs run/review`。
- 不发布到旧长目录。
- 不从旧 `reviews/` 构建默认 dataset。
- 不提交 `diagnostics/` 下的大模型、大 CSV 或临时实验输出。
