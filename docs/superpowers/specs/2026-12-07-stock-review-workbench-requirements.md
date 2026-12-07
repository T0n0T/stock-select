# `stock-review` 需求清单（本地投资人 Agent 工作台）

日期：2026-12-07（修订版 v2）  
状态：上游只读契约 v2 已冻结并交付；工作台设计已由独立平台方案细化（见 [Phase 2 主观技术分析平台架构](t3-thread://v2/b08e69d5-59c6-437c-9909-f61b6e3e0f2d/699c9604-1534-4d00-b567-74b01921417a)，采用 Vue 3 + Lightweight Charts + DuckDB + DeepAgents 盲审隔离 + 方法级记忆 + T+5 观察池与可插拔出场状态机）  
项目定位：遵守数据应用契约的独立 Agent 复盘与研判工作台（候补作为 `stock-desk` 的本地投资人 Agent）  
关联文档：[stock-select 复盘与画图功能拆除方案](../plans/2026-12-07-stock-select-review-decommission-plan.md)

---

## 1. 项目定位与角色转变

从 `stock-select` 移出画图、子代理读图、重复入选追踪与 HTML 复盘报告后，新项目（暂名 `stock-review`）的定位**不再是 `stock-select` 的附属后处理脚本**，而是重构为一个**严格遵守上游数据应用契约的独立投资研判 Agent 工作台**，并面向未来作为 **`stock-desk` 体系中的一个本地投资人 Agent** 进行抽象。

### 推进原则

`stock-review` 必须在 `stock-select` 修订并冻结只读契约后，**率先用真实产物跑通一期并完成验收**，再触发 `stock-select` 侧退役对应旧复盘入口；若盘中复盘排入 `stock-review` 二期，则 R1/R2 的盘中能力与 `stock-select` 旧盘中复盘入口退役时间同步延后至二期验收。

### 新旧定位对比

| 维度 | 旧形态（内嵌在 `stock-select`） | 新形态（独立 `stock-review` Agent 工作台） |
| --- | --- | --- |
| 核心定位 | 选股 CLI 附带的画图 + 任务导出 + HTML 合并脚本 | 遵守数据应用契约的本地投资人 Agent 工作台 |
| 候选来源 | 强绑定 `stock-select` 的 `select/` 目录 | 以 `stock-select` 为首要上游契约源，同时支持任意股票清单（自选池、持仓池、`stock-desk` 派发标的） |
| 行情与图表数据 | 耦合 `stock-select` 275 MB 内部 `prepared` 缓存 | 直连只读 `stock-cache` 行情与指标底座（固定分析日上限、`source_dataset` 与 `calc_version`） |
| 写入与状态隔离 | 通过 `review-merge` 原地覆写 `stock-select` 的 `display.json` | 严格只读上游，所有图表、上下文、研判原文、结论与报告落盘在工作台自有空间 |
| 研判能力 | 写死单套游资 Prompt 字符串 + 依赖人工手工触发步骤 | 可配置投资人视角（Persona / Rubric）、单票失败状态与定向补审闭环、面向 `stock-desk` 预留标准输入/输出语义契约 |

### 生态位置与数据流

```mermaid
flowchart LR
    subgraph UP["上游数据与应用契约（严格只读）"]
        CACHE[("stock-cache<br/>DuckDB / Quack<br/>固定 trade_date 上限 · source_dataset · calc_version<br/>日/周/月行情 · 均线 · MACD/KDJ · 缠论 · 资金流 · 指数")]
        SELECT[("stock-select<br/>Readonly Contract（run_id 整批清单）<br/>run.json · display.json · feature_vectors.json<br/>factors_source 快照 · 历日 candidates/")]
        EXT[("外部短线情报（按需扩展）<br/>龙虎榜 · 题材催化 · 公告新闻")]
        ADHOC[("其他标的来源（按需扩展）<br/>自选股 · 持仓 · stock-desk 派发")]
    end

    subgraph WB["stock-review：本地投资人 Agent 工作台"]
        CTX["1. 契约消费与上下文组装<br/>整批 run_id 校验 · 合法缺字段容错<br/>历日重复入选还原 · 证据打包"]
        VIS["2. 多模态视觉证据生产<br/>直连查库画图 · 指标补算<br/>盘中绑定选股时点 today_bar"]
        AGENT["3. 投资人子代理并发研判<br/>单票上下文隔离 · 视觉+数值双核验<br/>防编造约束 · 质检重试与单票补审"]
        MEMO["4. 研判汇总与工作台产物<br/>结构化投资备忘 · 风险标签<br/>未完成显式标示 · HTML 审阅报告"]
        CTX --> VIS --> AGENT --> MEMO
    end

    subgraph DOWN["下游消费方"]
        HUMAN["人类交易员<br/>交互审阅报告 / 单票补审 / 决策复核"]
        DESK["stock-desk（待定）<br/>上层投资人协作桌面 / 多 Agent 编排"]
    end

    CACHE --> VIS
    CACHE --> CTX
    SELECT -. "只读契约（严禁回写）" .-> CTX
    EXT -. "可选" .-> CTX
    ADHOC -. "可选" .-> CTX
    MEMO --> HUMAN
    MEMO -. "标准研判输出契约" .-> DESK
```

---

## 2. 数据应用契约与合规红线

工作台必须以“**数据应用契约消费方**”的身份接入所有上游数据，严格遵守版本校验、整批一致性、合法缺字段语义及查库隔离规则。

### 2.1 对 `stock-select` 的只读契约依赖

| 上游产物（相对 `STOCK_SELECT_RUNTIME_ROOT`） | 级别 | 消费内容与整批校验 | 合法缺字段与容错边界 |
| --- | --- | --- | --- |
| `select/<key>.<method>/run.json` | 必需（最后原子发布的整批清单） | `schema_version`、`run_id`、`provenance`、`pick_date`、`intraday`、`rows`、`factors_source`、`artifacts`（各文件相对路径与 `sha256`）、`environment`、`market_env_score`、`sentiment_cycle`、`score_entry_policy` | • 无模型时可缺 `provenance.model_sha256`、`artifacts.feature_vectors = null`<br>• 盘中或无 DB 时可缺 `market_env_score`、`sentiment_cycle`<br>• 未绑门控时可缺 `score_entry_policy`<br>• 历史旧目录无 `run_id` 时按兼容模式降级读取 |
| `select/<key>.<method>/display.json` | 必需 | `rows[]`（按 `model_rank` 1-based 升序）：`code`、`name`、`industry`、`model_rank`、`model_score`、`raw_model_score`、`entry_assessment`、盘中 `today_bar`；须校验 `envelope.run_id == run.json.run_id` | • 可缺 `name` / `industry`（从 `stock-cache` `stock_basic` 补查或显示 `-`）<br>• 无模型/旧缓存可缺 `raw_model_score`、`entry_assessment`<br>• **不依赖也不消费 `llm_*` 字段**（无论存在与否一律忽略） |
| `run.json.factors_source` 指向的因子快照 | 推荐 | 本次排序实际使用的因子矩阵与诊断信息（校验 `artifacts.factors.sha256`，隔离 `screen --export-factors` 并发覆盖） | 自选股/持仓等非 `stock-select` 标的或缺少该文件时，降级至 `stock-cache` 结构化数值核验（见 R3） |
| `select/<key>.<method>/feature_vectors.json` | 可选（按清单声明） | `rows[]`：`code`、`feature_names`、`values`、`missing_numeric_features`、`model_key` | • 仅当 `run.json.artifacts.feature_vectors` 非 `null` 时读取并校验 `run_id`<br>• **特征维数必须按 `feature_names` 动态解析，严禁假设固定维数** |
| `candidates/<date>.<method>.json`（历日） | 推荐（一期重复入选追踪必需） | 近 N 个交易日各方法的候选 `code` 列表 | 用于还原多日、跨方法重复入选轨迹（**注意：`record.csv` 按单个 `code` 去重只保留最新一行，不可用于还原多日轨迹**） |

### 2.2 对 `stock-cache` 的只读查询契约

工作台通过只读连接（本地 DuckDB 文件或 Quack 服务）直接按标的列表查询，**每条查询必须遵守 `stock-cache` 数据使用契约**：

1. **严格锁定分析日上限（严禁未来数据泄漏）**：
   - EOD 模式：所有行情与计算表查询必须限定 `trade_date <= <pick_date>`；
   - 盘中模式：历史 EOD 基底查询必须限定 `trade_date < <pick_date>`，当日 K 线严格使用上游 `today_bar`。
2. **显式限定来源与计算版本**：
   - `calc_daily_indicators`、`calc_daily_czsc_structure`、`calc_daily_rolling_factors`、`calc_indicator_state`、`calc_period_bars` 必须带过滤条件：`source_dataset = 'stock_stk_factor_pro'` 与 `calc_version = 'v3-macd-kdj-czsc-1'`；
   - `calc_daily_industry_moneyflow` 必须带过滤条件：`calc_version = 'sw2021-l2-v1'`。
3. **口径与缺失值规范**：
   - `calc_daily_indicators.*_macd_hist_x2_asof` 为 `2 * (dif - dea)`，绘图若采用 `dif - dea` 口径需除以 `2.0` 保持一致；
   - `calc_daily_czsc_structure` 须检查 `*_source_bar_valid`，指标窗口不足或结构未成形返回的 `NULL` 必须保持缺失语义，不得静默填零。

| 数据类别 | `stock-cache` 来源表 | 核心用途 |
| --- | --- | --- |
| 日线前复权 OHLCV、成交量（手）、成交额（千元）、换手率、估值 | `stock_stk_factor_pro` | 蜡烛图、量能、市值与换手“射程”评估、缺因子场景的数值双核验 |
| 证券名称与基础信息 | `stock_basic` | 补全缺失的股票名称/行业 |
| 滚动均线与区间位置 | `calc_daily_rolling_factors` | `ma25_qfq`、`ma144_qfq`、`ma220_qfq` 与区间位置 |
| 日/周/月 MACD 与 KDJ | `calc_daily_indicators` / `stock_stk_factor_pro` | 附图 MACD、多周期共振核验 |
| 日/周/月缠论结构快照 | `calc_daily_czsc_structure` | 笔、中枢、前高、定价线视觉标注与结构核验 |
| 个股与行业资金流 | `stock_moneyflow`、`calc_daily_industry_moneyflow` | 主力/大单承接与申万二级行业资金共振 |
| 大盘与申万二级行业指数 | `index_idx_factor_pro`、`index_sw_member` | 个股相对所属板块与大盘强弱对比 |

**工作台侧自行补算的少量展示指标**：
- `zxdq`：`EMA(EMA(close, 10), 10)`；
- `zxdkx`：`(MA14 + MA28 + MA57 + MA114) / 4`；
- `vol_ma120`：成交量 120 日滚动均值（查询行情时需向前预热至少 120 个额外交易日）。

### 2.3 盘中选股时点绑定规范

- 盘中复盘的当日 K 线（`today_bar`）**必须来自 `stock-select` 该次排序实际使用的实时快照**（包含 `trade_date`、带 `+08:00` 时区的 `quote_time`、`price_basis = "raw_live_asof_pick_date"`、`ref_adj_factor`、价格（元）、成交量（手）、成交额（千元）），**禁止工作台在事后重新拉取实时行情替代**，否则会导致图表与模型原分对应不同盘面。
- 当拼接 `T-1` 历史前复权行情与当日 `today_bar` 时，须按 `ref_adj_factor` 统一复权基准（同日无除权时直接对齐，若历史查询使用原始价则按 `row.adj_factor / ref_adj_factor` 复权至 `pick_date`），并明确标注当日成交量为未收盘累计量。
- 若读取历史盘中产物时 `today_bar` 缺失（旧产物），工作台不得静默拿收盘价或盘后重拉行情顶替，而必须在单票上下文与报告中显式标记 **“缺少选股时点盘中快照，视觉证据不足”**。

### 2.4 契约合规红线

1. **只读上游**：绝不写入、修改或删除 `stock-select` 的 `runtime/` 目录及 `stock-cache` 数据库中的任何内容。
2. **严禁读取上游内部缓存**：不依赖 `stock-select` 的 `runtime/prepared/*.parquet`。
3. **跨批次防混读与版本快速失败**：校验 `run_id` 与文件 `sha256`（冲突时有限重试并报错，不静默混读）；对 `schema_version == 0` 或大于支持上限的上游产物直接 fail-fast 报错；对同大版本新增未知字段保持容忍。
4. **保持上游排序不可变**：任何复盘意见仅作为独立注解与风险提示呈现，绝不改写或覆盖上游 `model_rank`、`model_score`、`raw_model_score` 与 `entry_assessment`。
5. **事实边界诚实性**：缺少龙虎榜、公告或题材催化数据源时，Agent 必须明确标注“无对应数据源”，严禁编造席位、财务或新闻事实。

---

## 3. 需求清单（按能力域与优先级分层）

> 注：本清单聚焦**能力需求、数据契约语义与验收标准**，刻意不预设具体 CLI 命令、参数形态或内部代码结构，留待新项目立项技术设计阶段按工作台 / `stock-desk` Agent 架构统一定义。

### P0：一期基线承接需求（确保从 `stock-select` 移交后零能力回退）

#### R1. 契约接入、合法缺字段处理与标的筛选
- 支持读取 `stock-select` 的 EOD（`<date>.<method>`）产物（盘中 `<date>.intraday.<method>` 若排入一期则同期承接，若排入二期则同步延后旧盘中入口退役），按 `run.json` 批次清单校验 `schema_version`、`run_id` 与关联文件 `sha256`，兼容新旧共享契约样例。
- 优雅处理全部合法缺字段与空候选日（`rows == 0` 正常输出“当日无候选”报告；缺模型、缺特征向量、缺市场分或情绪周期时降级展示对应占位说明而不崩溃）。
- 明确按门控筛选的语义：
  - 按 `open` 筛选时，**缺失 `entry_assessment` 的标的一律不视为可开仓**（直接排除并提示“未配置或未生效开仓门控”）；
  - 按 `observe` 筛选时，缺失 `entry_assessment` 的标的显式标为 `unassessed` 并默认纳入观察（可按配置排除），绝不误判为 `open` 或 `discard`。
- 抽象统一的“待研判标的包”模型，支持同时接收 `stock-select` 选股结果与非 `stock-select` 来源（手工自选股/持仓清单）。

#### R2. 直连行情底座的视觉图表生产
- 针对待研判标的列表，直接按“分析日上限 + `source_dataset` + `calc_version`”契约从 `stock-cache` 拉取前复权历史行情，在本地补算 `zxdq`、`zxdkx`、`vol_ma120`。
- 若支持盘中模式，严格拼接来自 `stock-select` 当次排序的 `today_bar`（按约定复权基准与手/千元单位对齐），并在图题/角标注明行情截点时间（`quote_time`）；缺快照时标明证据不足。
- 并发渲染清晰可读的日线 K 线图（主图蜡烛线 + MA25 / zxdq / zxdkx；副图一成交量 + VolMA120；副图二 MACD DIF/DEA/柱），图表落盘工作台自有目录并支持缓存复用。
- 单票因停牌新股或历史数据异常导致画图失败时，不得中断整批其他标的，将该票标记为图表缺失状态并透传至研判与报告层。

#### R3. 单票隔离的并发子代理研判与降级/重试闭环（核心投资人 Agent 能力）
- **独立隔离执行**：每只待研判标的必须真实分派独立子代理并发执行，彼此上下文隔离；主控编排层只负责准备上下文、分派、质检与汇总，**严禁主控代理越权代写任何单票结论**。
- **游资/短线基线研判口径**（不做长线 DCF）：覆盖射程（市值/成交额/换手）、题材与板块辨识度、涨停/连板与形态结构、量价承接与派发风险、市场情绪周期匹配度。
- **视觉 + 数值双核验（含缺因子/自选股降级规则）**：
  - 当存在 `stock-select` `factors_source` 与 `feature_vectors.json` 时：强制结合图表、精选短线因子卡片与按 `feature_names` 动态展开的模型入参特征三方交叉核验（标记 `evidence_mode = "select_factors_and_chart"`）；
  - 当属于自选股/持仓或上游缺因子文件时：自动降级为以 `stock-cache` 提取的**标准行情数值核验包**（当日 OHLCV、涨跌幅、换手率、总/流通市值、量比与近 5/20 日均量比、MA25/MA60/MA144 偏离度、日/周 MACD 与 KDJ、CZSC 笔与中枢状态、近 5 日个股资金流、申万二级相对强弱）配合图表完成双核验（标记 `evidence_mode = "market_cache_and_chart"`）；
  - 当单票图表缺失时：显式标记 `INCOMPLETE_MISSING_CHART`（或仅作受限提示，绝不伪装成已读图结论）。
- **结构化输出、重试耗尽与单票补审**：
  - 单票沉淀可审计的原始研判记录（标的、`agent_id`、立场 `KEEP`/`CAUTION`/`REJECT`、置信度、证据模式 `evidence_mode`、读图观察、短线逻辑、风险标签、证据引用、一句话中文结论）；
  - 编排层自动校验结构合法性、动作枚举合法性及是否实际完成读图；失败时对单票执行有限次定向重试；
  - **重试耗尽语义**：当某票重试次数耗尽仍失败时，整批流程不崩溃也不以主控推断填充，该票状态落为终态 **`INCOMPLETE_RETRY_EXHAUSTED`**（或 **`INCOMPLETE_INVALID_OUTPUT`**）并记录最后一次错误原因，支持后续**单独对该票触发补审**而不重跑已成功标的。

#### R4. 复盘汇总与独立可读 HTML 审阅报告
- 整合当日市场环境分/情绪周期/门控摘要（缺失时优雅降级）、按上游顺序保留的模型排序与门控结论、单票短线立场符号（`↑` / `→` / `↓` / 未完成标记）、置信度、风险标签、近期重复入选标记、一句话结论、K 线图表与原始研判，生成独立 HTML 审阅报告。
- 对状态为 `INCOMPLETE_*`（缺图、重试耗尽、输出无效）或盘中缺 `today_bar` 的标的，报告中必须醒目展示**未完成/证据不足状态与原因**，不遗漏也不混同于正常结论。
- 严格保证安全与可读性边界：完整 HTML 转义、防路径穿越检查、超长原始输出保护（保留截断提示与原文位置），报告独立打开即可查阅图表。

#### R5. 近期重复入选轨迹追踪（一期承接 `recurring-candidates`）
- 为保障从 `stock-select` 迁移后“零能力回退”，将近期重复入选追踪纳入一期基线：
  - 基于 `stock-cache` 交易日历回溯最近 N 个交易日（默认 10 日），只读扫描上游历日 `runtime/candidates/<date>.<method>.json`（支持单方法或跨 `b2`/`scm`/`pbm` 多方法组合），还原每只标的的多日出现轨迹（如 `repeat:b2@2026-12-01,pbm@2026-12-03`）；
  - 明确不以 `record.csv` 作为轨迹数据源（因其按单个 `code` 去重仅存最新一条，只能作为可选最新 Top30 快照参考）；
  - 将重复入选轨迹同步注入子代理上下文与 HTML 审阅报告。

#### R6. 工作台自有状态与产物管理
- 所有工作台产物（图表、任务与单票完成状态、子代理原始研判、汇总注解、HTML 报告）均按隔离维度（如 `<artifact_key>.<method>` 或独立工作会话 ID）存储在工作台自有目录，彻底不触碰上游目录。
- 支持整批幂等重跑、**单票定向补审（只重跑未完成或指定标的并刷新报告）**与盘中原地刷新，不残留临时垃圾文件。

---

### P1：面向 Agent 工作台的体验与深度增强

#### R7. 多周期与结构化视觉证据升级
- 在日线基线图之外，支持按需产出**周线图**或日周联立视图；
- 利用 `stock-cache` 现成表能力，在图表或摘要卡片中可选叠加：**缠论笔与中枢区间**（`calc_daily_czsc_structure`）、**所属申万二级行业与大盘相对强弱曲线**、**近 5 日资金流向**。

#### R8. 可插拔投资人视角与评审模板（Persona / Rubric）
- 将原先硬编码的单一游资提示词抽离为可配置、可版本化的评审视角模板（例如：短线游资接力视角、波段趋势回踩视角、严格风控否决视角）。
- 支持按上游选股方法（`b2` / `scm` / `pbm`）或市场情绪阶段（如退潮期自动加重风控权重）选择对应视角或组合多视角会审。

#### R9. 外部短线情报源扩展接口
- 预留独立情报适配层，后续按需接入**龙虎榜席位**（游资/机构/拉萨天团识别）、**题材概念主线与催化新闻**、**当日涨跌停梯队与炸板生态**，在不侵入 `stock-select` 的前提下补齐短线复盘关键信息。

#### R10. 人类在环（Human-in-the-Loop）审阅工作台体验
- 升级报告与交互视图：支持按动作（`KEEP`/`CAUTION`/`REJECT`/`INCOMPLETE`）、上游门控（`open`/`observe`/`discard`/`unassessed`）、风险标签筛选，支持多方法同日结果横比，支持记录交易员人工批注与最终采纳/否决笔记，并支持单文件自包含导出便于归档分享。

---

### P2：面向 `stock-desk` 本地投资人 Agent 的演进预留

#### R11. 标准 Agent 语义契约（面向 `stock-desk` 接入）
- 将工作台的核心研判内核与具体交互外壳解耦，形成清晰的双向业务语义边界：
  - **输入上下文包（Context Bundle）**：标的列表（可来自 `stock-select` 契约或 `stock-desk` 直接派发）、分析时点（EOD / 盘中）、市场环境摘要、可选投资人视角配置；
  - **输出研判包（Investment Memo / Review Decision）**：每票结构化立场、完成状态、置信度、关键理由、显式风险否决项、证据链引用（图表与数据锚点）、以及可供人类打开复核的审阅报告位置。
- 借此使 `stock-review` 既能独立作为本地工作台运行，也能平滑注册为 `stock-desk` 中的一名“本地投资人 Agent”，参与多投资人协作或统一任务派发。

#### R12. 复盘质量回溯与自我校准（只读闭环）
- 基于工作台沉淀的历史研判结论，按需只读关联 `stock-cache` 后续 `T+1..T+5` 实际走势，统计不同立场及风险标签的真实区分度与避坑效果；
- 回溯结果仅用于迭代投资人 Agent 的评审视角与风险规则，**不反向污染上游 `stock-select` 的量化模型训练**。

---

## 4. 明确的非目标

为防止边界再次膨胀，以下内容**明确不属于 `stock-review` 范围**：
- **不做**全市场选股筛选、策略规则计算或技术因子库维护（归 `stock-select`）；
- **不做**量化排序模型的特征工程、训练、调参、回测与模型发布（归 `stock-select`）；
- **不做**原始全市场历史数据的抓取与入库维护（归 `stock-cache`）；
- **不做**全自动实盘下单执行，始终保持“结构化研判 + 风险揭示 + 人类最终拍板”；
- **不在本阶段锁定**具体交互形态（CLI / Web / MCP / Agent Skill 细节）或底层实现语言。

---

## 5. 待审阅确认事项

1. **与 `stock-desk` 的融合节奏**：`stock-review` 是一期就按 `stock-desk` 的本地投资人 Agent 规范直接设计，还是先以独立本地工作台跑通 P0（R1–R6），再按 `stock-desk` 的协议做薄适配层？
2. **盘中复盘排期**：一期是否承接盘中模式（绑定 `stock-select` 的 `today_bar`），还是先聚焦 EOD、盘中延至二期（并相应推迟 `stock-select` 旧盘中复盘入口退役）？
3. **报告交付形态**：HTML 审阅报告是偏好轻量的目录引用（工作台自有目录相对路径引用 PNG），还是偏好单文件自包含（内嵌图片，便于直接归档或转发）？
4. **一期视角模板**：一期先保持游资/短线单视角把闭环跑稳，还是在一期就将视角模板化（R8）？
