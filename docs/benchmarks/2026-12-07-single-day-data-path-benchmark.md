# 单日数据路径性能基准与局部优化报告（阶段六）

日期：2026-12-07  
分支：`refactor/training-inference-pipeline`  
基准工具：[bench_single_day.rs](../../examples/bench_single_day.rs)（只读输入，临时目录输出，不修改生产 runtime 目录）

## 1. 测试环境、数据范围与测量方法

### 机器与编译环境

| 项目 | 配置 |
| --- | --- |
| CPU | Intel Core i7-14700KF（`x86_64`，14 核 / 28 线程） |
| 内存 | 15 GiB RAM |
| 操作系统 | Linux |
| Rust 工具链 | `rustc 1.93.1 (01f6ddf75 2026-02-11)`，`--release` 优化构建 |

### 数据范围（真实单日全市场样本）

- 选股交易日：`2026-12-03`（EOD，真实本地 DuckDB 与已落盘 `prepared` schema 21 ZSTD Parquet 缓存）。
- 主缓存文件 `2026-12-03.parquet`：`261.94 MiB`，`1,337,183` 行，`5,609` 只股票，`243` 个交易日，`5,367` 条选股日行，`2` 个 Row Group（`rg0 = 1,048,576` 行，`rg1 = 288,607` 行），`263` 列（`26` 个基础列 + `237` 个非空扩展 `db_factors` 列，其中 `36` 列为高密列 `> 10,000` 非空值）。
- 选股日上下文文件 `2026-12-03.context.parquet`：`3.18 MiB`，`5,367` 行，`1` 个 Row Group，`2,057` 列（`26` 个基础列 + `2,031` 个指数与申万二级行业上下文列）。
- 全量解码后的 `db_factors` 键值总数：`58,243,993` 条（单行历史平均约 `43.5` 个键，另含选股日 `5,367 × 2,031` 上下文键）。
- 当日策略按生产默认 `TurnoverTop(5000)` 股票池（[screening/mod.rs](../../src/screening/mod.rs) `screen_turnover_top_candidates_from_prepared`）真实筛出的候选与模型：
  - `pbm`：`27` 只候选股（与当日生产产物 `candidates/2026-12-03.pbm.json` 100% 集合一致，`6,560` 行候选历史），加载已发布的真实 `lightgbm_text` 模型（无外部网络调用）。（注：初稿未施加 `TurnoverTop(5000)` 池过滤时全市场 5,609 股筛出 29 只；收口后已与生产默认池严格对齐。）
  - `scm`：`4` 只候选股（`972` 行候选历史），加载已发布的真实 `lightgbm_text` 模型；`cyq_perf`/`cyq_chips` 预热 1 次并缓存于隔离临时目录，优化前后全部计时轮次均命中同一份本地缓存（`cache_hits=4/4`，无网络抖动）。
  - `b2`：`2026-12-03` 全市场与 `TurnoverTop(5000)` 均筛出 `0` 只候选股，且无已发布模型目录，故当日无可跑 `run_selection` 样本。

### 测量方法与合并门槛（测量前预先锁定）

- **时间测量**：每个微基准和独立 `run_selection` 均执行 `1` 次预热 + `5` 次重复计时，取中位数（`median`）；所有输出写入隔离临时 `--runtime-root`。
- **峰值内存**：读取 `/proc/self/status` 的 `VmRSS` 与 `VmHWM`。端到端 `run_selection` 独立峰值内存通过 `--mode run-only` 在独立干净进程中测量（不叠加基准脚本自身持有的全量 `PreparedDataset`）。
- **预声明合并门槛**：
  1. 目标阶段需占选股主路径（DB 后）总耗时 **≥ 5%** 或单日耗时 **≥ 50 ms**（或占峰值 RSS **≥ 10%**）；
  2. 优化需在同一输入 5 次中位数下达到该阶段 **≥ 25%** 提速（或端到端 **≥ 10%** 提速 / 峰值 RSS **≥ 15%** 下降）；
  3. 全部选股产物（`candidates.json`、`factors.json`、`ranked.json`、`feature_vectors.json`、`display.json`）必须与优化前 **100% 逐字节 SHA-256 一致**，且全部 Rust 与 Python 回归测试通过。
  4. 未达标阶段一律保持现有实现。

## 2. 优化前完整单日路径基线

### 2.1 数据库流式筛选与 prepared 缓存构建路径（`--include-db`，`scm`）

| 阶段 | 耗时 | 峰值内存 (`VmHWM`) / 结束 RSS | 说明 |
| --- | ---: | ---: | --- |
| `db_stream_read`（DuckDB 流式拉取） | `26,986.8 ms` | — | 全市场 `1,336,922` 行（`243` 个交易日） |
| `prepare + strategy + parquet_write` | `43,650.9 ms` | — | 5,609 股指标计算 + 策略判定 + 263/2,057 列 ZSTD Parquet 流式写盘 |
| `write_candidates` | `1.0 ms` | — | 写出 `candidates.json` |
| **合计（`run_db_native_screen_with_stream_loader`）** | **`70,637.7 ms`** | **`3,440.6 MiB` / `757.2 MiB`** | 每日一次 EOD 重算构建，非选股主瓶颈 |

### 2.2 缓存命中后的单日选股路径基线（`--mode full` 与 `--mode run-only`，生产 `TurnoverTop(5000)` 池）

| 阶段 / 热点 | `pbm`（27 候选） | `scm`（4 候选） | 峰值内存影响 | 是否达到优化门槛 |
| --- | ---: | ---: | --- | --- |
| **独立进程 `run_selection` 端到端（`27c292f` 基线）** | **`10,716.5 ms`** | **`9,859.6 ms`** | **Peak `6,108.2` / `6,108.3 MiB`** | 主目标 |
| ① `prepared_cache_read`（全量解码） | **`10,633.1 ms`** | **`9,738.2 ms`** | **`+5,773.7` / `+5,773.8 MiB`** | **达标（主瓶颈，占 85%–92% 耗时与 >94% 内存）** |
| ② `inject_prepared_history`（逐票线性扫描） | **`798.55 ms`** | **`117.15 ms`** | 21.6 MB / 3.2 MB JSON | **达标（≥ 50 ms，且随候选数 $O(C \times N)$ 线性膨胀）** |
| ③ `StockHistoryView` 借用路径 (`compute_row`，全量池基线参考) | `120.85 ms`（29 股） | `11.81 ms`（4 股） | 数千次 `BTreeMap` 临时克隆 | **达标（`pbm` ≥ 50 ms，且优化 ① 后占因子计算主耗时）** |
| `market_state_accumulator`（全量遍历） | `304.10 ms` | `305.26 ms` | 附着于全量行 | **并入 ① 流式列聚合消除** |
| `strategy_screen_from_prepared`（`TurnoverTop(5000)`） | `255.6 ms` | `253.6 ms` | 仅筛选阶段使用 | 独立缓存筛选路径，非 `run_selection` 阶段 |
| `FactorRow` / `db_factors` 合并（`db_extras`） | `8.74 ms` | `1.11 ms` | 可忽略 | **不达标，保持现状**（保留 `FactorWriter` 严格冲突校验） |
| `model_inference`（`lightgbm_text` 加载 + 推理） | `0.33 ms` + `0.24 ms` | `1.02 ms` + `0.29 ms` | 可忽略 | **不达标（< 0.05%），保持现状** |
| `artifact_write`（因子产物 + 信封写入） | `8.38 ms` + `24.36 ms` | `1.72 ms` + `2.62 ms` | 可忽略 | **不达标（< 35 ms），保持现状** |

### 2.3 根因诊断

```mermaid
flowchart TD
    P["2026-12-03.parquet (261.9 MiB, 263 cols, 1.34M rows) + context.parquet (3.18 MiB, 2,057 cols)"]
    P --> OLD["优化前：load_prepared_dataset_for_mode 全量解码"]
    OLD --> ALLOC["为全部 5,609 股分配 5,824 万个 BTreeMap 堆 String 键 (+5.77 GiB RAM, 9.45–10.24 s)"]
    ALLOC --> DROP["run_selection 仅使用 4–29 只候选股，99.5% 股票的 db_factors 随即丢弃"]

    P --> NEW1["优化后 Pass 1：Parquet ProjectionMask (≤10 标量列)"]
    NEW1 --> MS["流式完成 MarketStateByDateAccumulator + 窗口/行数校验 + 命中 RowGroup 定位"]
    P --> NEW2["优化后 Pass 2：按命中 RowGroup 仅解码 candidate_codes"]
    NEW2 --> CTX["校验全量 context.parquet 行，仅向候选股合并上下文 db_factors"]
    MS --> PIPE["build_candidate_factor_rows_with_market_state + 零拷贝 StockHistoryView"]
    CTX --> PIPE
```

1. **主瓶颈 ①（缓存读取与内存爆炸）**：`load_prepared_dataset_for_mode` 将 5,609 只股票的 133.7 万行（含 237 个历史扩展列）和 5,367 行的 2,031 个上下文列全部物化为 `PreparedRow` 与 `BTreeMap<String, f64>`（共 5,824 万个堆 `String` 键，消耗 `+5.77 GiB` 内存与 `9.5–10.2 s`），但 `run_selection` 对 99.5% 的非候选股票仅需要 8 个标量列计算日度 `MarketStateByDateAccumulator`，其余字段全部被立即丢弃。同样，`src/main.rs` 中 `resolve_prepared_market_environment` 此前也全量加载 5.8 GiB 缓存仅为了取选股日市场广度状态。
2. **瓶颈 ②（历史注入 $O(C \times N)$ 线性扫描）**：`inject_prepared_history_if_available` 对每只候选股重复调用 `history_payload_for_code(&dataset.rows, code)`，对 133.7 万行重复扫描 `C` 遍（`pbm` 29 只候选耗时 `834.36 ms`）。
3. **瓶颈 ③（`StockHistoryView` 借用路径退化与重复计算）**：
   - `CzscFamily`、`B2SemanticFamily`、`Ma25SemanticFamily` 此前调用 `history.as_input_rows()`，强制把 `&[&PreparedRow]` 复制为 `Vec<FactorInputRow>` 并克隆每一历史行的 `db_factors`（`pbm` 29 股耗时 `51.71 ms`，占借用路径 `42.8%`）；
   - `push_ma25_semantic_factors` 内部先调用 `push_rank_runtime_common_factors` 构造 `prepared_rows(history)` 并运行日/周 MACD 状态机，紧接着再构造第二遍 `prepared_rows(history)`（且每次都克隆全部 `db_factors`，尽管状态机从不读取 `db_factors`）并再跑一遍日/周 MACD 状态机，导致 `ma25_semantic` 单项高达 `37.10 ms`。

## 3. 实施的局部优化（零新增外部依赖）

1. **候选作用域流式 Parquet 读取器与并发快照一致性（[cache.rs](../../src/cache.rs)、[market_state.rs](../../src/factors/market_state.rs)、[run.rs](../../src/engine/run.rs)、[main.rs](../../src/main.rs)）**：
   - 在 `MarketStateByDateAccumulator` 新增 `observe_values(...)`（`observe_row` 直接复用，保证单一公式来源与相同累加顺序）；
   - 新增 `PreparedSelectionCache` 与 `load_prepared_selection_cache_for_mode`：所有 prepared 缓存写路径（含流式写与全量写）均采用临时文件原子 `rename`，并在 `data.parquet` / `context.parquet` footer 写入 `stock_select_snapshot_id`、在 `meta.json` 写入对应 `snapshot_id` 与 `has_context_file`；读方通过 `open_consistent_prepared_cache_snapshot` 一次性校验三文件 `FileIdentity`、代际 `snapshot_id` 与上下文存在性并绑定句柄，Pass 1 克隆句柄投影 `≤10` 列流式聚合，Pass 2 同一句柄 `seek(0)` 仅解码 `candidate_codes`，`.context.parquet` 复用绑定句柄校验合并，既无二次路径打开，也彻底拦截写方仅替换部分文件时的跨代混拼（同时保持无 `snapshot_id` 旧缓存可读）；
   - `run_selection` 与 `resolve_prepared_market_environment` 接入该路径，保持 `load_prepared_dataset_for_mode` 与无缓存时的 DB 内存回退路径完整不变。
2. **单遍分组历史注入（[cache.rs](../../src/cache.rs)、[run.rs](../../src/engine/run.rs)）**：
   - 新增 `history_payloads_by_code(rows, codes)`（与 `history_payload_for_code` 共用单行序列化器），单遍扫描分组排序，消除 $O(C \times N)$ 扫描。
3. **`StockHistoryView` 借用零拷贝与 `semantic` 去重（[history.rs](../../src/factors/history.rs)、[macd_trend_state.rs](../../src/factors/macd_trend_state.rs)、[macd.rs](../../src/factors/macd.rs)、[czsc.rs](../../src/factors/czsc.rs)、[semantic.rs](../../src/factors/semantic.rs)、[family.rs](../../src/factors/family.rs)）**：
   - 在 `StockHistoryView` 增加零拷贝行访问器、`resolved_dif_dea()`、`derived_zx` 共享缓存以及 `ma25`/`ma60`/`zxdkx`/`zxdq` 全值命中短路；
   - `CzscFamily`、`Ma25SemanticFamily` 与 `B2SemanticFamily` 直接消费 `&StockHistoryView`，借用路径全程 **0 次** `as_input_rows()` 物化；`push_ma25_semantic_factors_from_view` 将日/周 MACD 分类收敛为单次计算并消除全部无效 `db_factors` 克隆。

## 4. 优化前后同输入对比（`2026-12-03`，生产 `TurnoverTop(5000)` 池，5 次中位数）

### 4.1 独立进程端到端 `run_selection`（`--mode run-only`，`27c292f` 基线 vs 当前实现含并发快照句柄绑定）

| 方法 | 指标 | 优化前基线（`27c292f`） | 优化后 | 改善幅度 | 门槛判定 |
| --- | --- | ---: | ---: | ---: | --- |
| **`pbm`（27 候选）** | 端到端中位耗时 | `10,716.5 ms` | **`1,129.8 ms`** | **9.49×（-89.5%）** | 远超 ≥10% |
| `pbm`（27 候选） | 独立峰值内存 (`VmHWM`) | `6,108.2 MiB` | **`331.7 MiB`** | **18.41×（-94.6%）** | 远超 ≥15% |
| `pbm`（27 候选） | 因子计算日志耗时 | `~418 ms` | **`32 ms`** | **13.1×（-92.3%）** | 远超 ≥25% |
| **`scm`（4 候选）** | 端到端中位耗时 | `9,859.6 ms` | **`736.6 ms`** | **13.39×（-92.5%）** | 远超 ≥10% |
| `scm`（4 候选） | 独立峰值内存 (`VmHWM`) | `6,108.3 MiB` | **`281.7 MiB`** | **21.68×（-95.4%）** | 远超 ≥15% |
| `scm`（4 候选） | 因子计算日志耗时 | `~369 ms` | **`4 ms`** | **92.3×（-98.9%）** | 远超 ≥25% |

```mermaid
xychart-beta
    title "独立 run_selection 中位耗时对比（ms，生产 TurnoverTop 5000 池）"
    x-axis ["pbm_优化前", "pbm_优化后", "scm_优化前", "scm_优化后"]
    y-axis "耗时 (ms)" 0 --> 11500
    bar [10717, 1130, 9860, 737]
```

```mermaid
xychart-beta
    title "独立 run_selection 峰值内存 VmHWM 对比（MiB，生产 TurnoverTop 5000 池）"
    x-axis ["pbm_优化前", "pbm_优化后", "scm_优化前", "scm_优化后"]
    y-axis "峰值 RSS (MiB)" 0 --> 6500
    bar [6108, 332, 6108, 282]
```

### 4.2 分阶段与热点微基准对比（`--mode full`，`pbm` 27 候选 / `scm` 4 候选）

| 阶段 / 热点 | `pbm` 优化前/对照 | `pbm` 优化后 | `pbm` 提速 | `scm` 优化前/对照 | `scm` 优化后 | `scm` 提速 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| prepared 缓存加载（全量 vs 候选作用域） | `10,633.1 ms` | **`1,033.1 ms`** | **10.29×（-90.3%）** | `9,738.2 ms` | **`783.8 ms`** | **12.42×（-92.0%）** |
| 历史注入（逐票全量 vs 单遍全量 / 单遍候选） | `798.55 ms` | `98.39 ms` / **`49.20 ms`** | **8.12× / 16.23×** | `117.15 ms` | `43.61 ms` / **`6.22 ms`** | **2.69× / 18.83×** |
| `StockHistoryView` 借用路径 (`compute_row`) | `120.85 ms`（29 股基线） | **`24.36 ms`**（27 股） | **~4.6×（单股 `0.902 ms`）** | `11.81 ms` | **`3.33 ms`** | **3.55×（-71.8%）** |
| `StockHistoryView` Owned 路径 (`compute_row`) | `62.61 ms`（29 股基线） | **`26.04 ms`**（27 股） | **~2.2×** | `7.24 ms` | **`3.11 ms`** | **2.33×（-57.0%）** |
| Family：`ma25_semantic` | `37.10 ms`（29 股基线） | **`1.15 ms`**（27 股） | **~30×（-96.7%）** | `3.20 ms` | **`0.15 ms`** | **21.3×（-95.3%）** |
| Family：`czsc` | `24.17 ms`（29 股基线） | **`4.71 ms`**（27 股） | **~4.8×（-79%）** | `2.77 ms` | **`0.58 ms`** | **4.78×（-79.1%）** |
| Family：`db_extras`（保持现状） | `8.09 ms` | `8.74 ms` | 保持不变 | `0.96 ms` | `1.11 ms` | 保持不变 |

> 口径说明：表 4.2 中 `pbm` 的 `StockHistoryView` 借用/Owned、`ma25_semantic`、`czsc` 四项微基准为早期全市场 29 股基线与当前 `TurnoverTop(5000)` 27 股实测对照，其提速倍数仅作量级参考；端到端结论与 Parity 以表 4.1 与第 5 节的同输入 `27 vs 27`（`pbm`）与 `4 vs 4`（`scm`）严格对照为准。
>
> 内存与格式转换说明：三项优化与并发快照一致性修复均基于既有 Arrow/Parquet 与 Rust 内存结构完成，**零格式转换成本**，未引入新依赖；独立 `run_selection` 峰值内存由 `6.11 GiB` 降至 `282–332 MiB`，同时保持 `PreparedRow` 与磁盘 Parquet schema 21 格式完全兼容。

## 5. Parity 验证结论

对优化前基线（`27c292f`）与当前实现在相同生产 `TurnoverTop(5000)` 池候选输入下的全产物执行 SHA-256 逐字节比对（`diff -u` 零差异）：

| 产物文件 | `pbm`（27 候选）字节数 | `pbm` 逐字节 Parity | `scm`（4 候选）字节数 | `scm` 逐字节 Parity |
| --- | ---: | :---: | ---: | :---: |
| `candidates.json` | `21,646,487` | 100% 一致 | `3,220,667` | 100% 一致 |
| `factors.json` | `4,971,013` | 100% 一致 | `740,078` | 100% 一致 |
| `feature_vectors.json` | `38,241` | 100% 一致 | `180,786` | 100% 一致 |
| `display.json` | `7,681` | 100% 一致 | `2,641` | 100% 一致 |
| `ranked.json` | `5,737` | 100% 一致 | `2,353` | 100% 一致 |

同时新增自动化回归测试覆盖多股选股缓存与全量路径一致、空候选与异常元数据/上下文拒绝、**并发替换缓存两代快照零混拼与重试一致性**、单遍分组历史注入一致，以及三方法（`B2`/`Scm`/`Pbm`）借用路径 0 次 `as_input_rows()` 物化与 Owned 路径逐字段一致。

## 6. 明确保持现状的非瓶颈项

- **模型推理（LightGBM / `linear_json`）**：加载与批量评分合计 `< 1.3 ms`，占比 `< 0.05%`，保持现有 `RankingModel::score_batch` 实现。
- **产物写入（`FactorArtifactWriter` / `ArtifactStore`）**：单日全产物写入合计 `< 35 ms`，保持现有原子写与信封校验实现。
- **`FactorRow` / `db_factors` 合并（`DbExtrasFamily` + `FactorWriter`）**：`pbm` 29 股（每股约 `2,480` 因子）仅耗 `8–9.5 ms`，为保护开发/测试严格冲突检测与静态契约可审计性，不改动合并结构。
- **Polars / 自定义二进制缓存格式**：实测证明仅用现有 `parquet` crate 的 `ProjectionMask` + 流式聚合即可将选股耗时压降 89%–92%、峰值内存压降 94%–95%，无需引入 Polars 或破坏 Parquet schema 21 通用格式。
- **DB 流式重算构建（`--include-db`，`70.64 s`）**：每日仅在首次 `screen` 执行一次，其中 DuckDB 读取占 `27.0 s`、全市场准备与宽表 ZSTD 写盘占 `43.65 s`；作为基线留档，不纳入本次选股路径改动。
