use std::collections::BTreeMap;

use chrono::NaiveDate;

use crate::data::capabilities::DataSourceDescriptor;
use crate::db::StreamOrder;
pub use crate::environment::market_regime::MarketRegimeInputs;
use crate::model::{DbDataGap, InstrumentInfo, IntradayTodayBar, MarketDataset, MarketRow};

/// 选股阶段从统一数据层取得的标准化结果。
#[derive(Debug, Clone, PartialEq)]
pub struct ScreeningDataLoad {
    pub dataset: MarketDataset,
    pub start_date: NaiveDate,
    pub intraday_bars: BTreeMap<String, IntradayTodayBar>,
    pub extra_stats: BTreeMap<String, usize>,
}

/// 统一市场数据提供器 seam（深模块外层接口）。
///
/// 对上层（`screening`、`environment`、`engine/run`、`display`）完全屏蔽：
/// - 底层是 DuckDB 直读，还是 DuckDB T-1 底座 + 实时源（Tushare / tdxrs）加工拼接；
/// - 实时源采用单源还是互补回退组合；
/// - 同一次运行内实时快照的复用缓存。
pub trait MarketDataProvider: Send + Sync {
    /// 声明当前数据提供器的标识、时效语义（EOD/盘中）与能力集合。
    fn descriptor(&self) -> DataSourceDescriptor;

    /// 加载选股窗口数据（EOD 直读；盘中内部完成历史窗口 + 实时拼接 + live MACD）。
    fn load_screening_data(&self, pick_date: NaiveDate) -> anyhow::Result<ScreeningDataLoad>;

    /// 仅重算指定股票的当日盘中结构，沿用选股窗口的价格基准。
    fn load_live_czsc_factors(
        &self,
        _pick_date: NaiveDate,
        _symbols: &[String],
    ) -> anyhow::Result<BTreeMap<String, BTreeMap<String, f64>>> {
        Ok(BTreeMap::new())
    }

    /// 按股票流式加载窗口行（供 EOD `--recompute` 低内存路径使用）。
    fn stream_screening_rows(
        &self,
        pick_date: NaiveDate,
        order: StreamOrder,
        consume: &mut dyn FnMut(MarketRow) -> anyhow::Result<()>,
    ) -> anyhow::Result<BTreeMap<String, DbDataGap>>;

    /// 加载指数日线历史（盘中若具备 `LiveIndexSnapshot` 能力则自动拼接当日实时指数行）。
    fn load_index_history(
        &self,
        ts_code: &str,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> anyhow::Result<Vec<MarketRow>>;

    /// 加载市场环境与情绪周期原始输入（不具备该能力时返回 `Ok(None)`）。
    fn load_market_regime_inputs(
        &self,
        pick_date: NaiveDate,
    ) -> anyhow::Result<Option<MarketRegimeInputs>>;

    /// 批量查询股票名称与申万二级行业。
    fn load_instrument_info(
        &self,
        codes: &[String],
    ) -> anyhow::Result<BTreeMap<String, InstrumentInfo>>;
}
