use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

/// 显式声明数据提供器可供给的原始或内部加工后的数据能力。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataCapability {
    /// 历史日线 OHLCV 窗口（支持批量或流式）。
    DailyOhlcvHistory,
    /// 当日完整盘后数据库因子（资金流、全量 stk_factor_pro、当日 CZSC 等）。
    SameDayEodFactorExtras,
    /// 上一交易日（T-1）结构快照（rolling / czsc / sw_l2 / stock_env）。
    PrevEodStructureSnapshot,
    /// 盘中全市场个股实时 OHLCVA 快照。
    LiveStockSnapshot,
    /// 实时行情自带昨收价（如 tdxrs 的 last_close）。
    LivePreClose,
    /// 盘中实时递推 MACD（dif / dea / hist / period_count）。
    LiveMacdState,
    /// 用当日实时行情重算日、周、月 CZSC 结构。
    LiveCzscStructure,
    /// 同口径日线 DEA 分位。
    LiveMacdDeaPctile,
    /// 核心指数历史日线（000001.SH / 000300.SH / 399303.SZ 等）。
    IndexDailyHistory,
    /// 核心指数盘中实时点位（tdxrs 支持，tushare rt_k 不支持）。
    LiveIndexSnapshot,
    /// 涨停池 / 炸板池历史数据（stock_limit_list_ths）。
    LimitListHistory,
    /// 可组装当日 `DailyMarketFacts` 及近 5 日情绪周期历史底座。
    MarketRegimeFacts,
    /// 股票名称与申万行业元信息。
    InstrumentMetadata,
}

/// 数据的业务时效语义：屏蔽“怎么取数/加工”，但明确保留“盘后终态 vs 盘中截面”。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DataFreshness {
    EodFinal,
    IntradaySnapshot { trade_time: String },
}

impl DataFreshness {
    pub fn is_intraday(&self) -> bool {
        matches!(self, Self::IntradaySnapshot { .. })
    }
}

/// 数据提供器对外暴露的统一元数据与能力声明。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataSourceDescriptor {
    pub source_id: String,
    pub freshness: DataFreshness,
    pub capabilities: BTreeSet<DataCapability>,
}

impl DataSourceDescriptor {
    pub fn new(
        source_id: impl Into<String>,
        freshness: DataFreshness,
        capabilities: impl IntoIterator<Item = DataCapability>,
    ) -> Self {
        Self {
            source_id: source_id.into(),
            freshness,
            capabilities: capabilities.into_iter().collect(),
        }
    }

    pub fn supports(&self, capability: DataCapability) -> bool {
        self.capabilities.contains(&capability)
    }

    pub fn supports_all(&self, required: &[DataCapability]) -> bool {
        required.iter().all(|cap| self.capabilities.contains(cap))
    }

    pub fn missing_capabilities(&self, required: &[DataCapability]) -> Vec<DataCapability> {
        required
            .iter()
            .copied()
            .filter(|cap| !self.capabilities.contains(cap))
            .collect()
    }
}
