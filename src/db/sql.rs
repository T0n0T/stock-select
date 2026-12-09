pub(crate) const DAILY_WINDOW_SESSION_SETTINGS_SQL: &str = "
    SET threads = 4;
    SET memory_limit = '1GB';
";

pub(crate) const DB_NATIVE_DAILY_WINDOW_QUERY: &str = "
        WITH query_params AS (
            SELECT $1::date AS start_date, $2::date AS end_date
        ),
        market_placeholder AS (
            SELECT 1
        )
        SELECT
            s.ts_code,
            s.trade_date,
            s.open::double precision AS open,
            s.high::double precision AS high,
            s.low::double precision AS low,
            s.close::double precision AS close,
            s.close_qfq::double precision AS _source_close_qfq,
            s.adj_factor::double precision AS adj_factor,
            s.vol::double precision AS vol,
            s.amount::double precision AS amount,
            s.turnover_rate::double precision AS turnover_rate,
            CASE WHEN c.ts_code IS NOT NULL THEN 1.0 ELSE 0.0 END::double precision AS _czsc_snapshot_available,
            CASE WHEN c.daily_source_bar_valid THEN 1.0 WHEN c.daily_source_bar_valid = false THEN 0.0 END::double precision AS _czsc_source_bar_valid,
            CASE c.daily_status
                WHEN 'invalid_source_bar' THEN 0.0
                WHEN 'no_finished_bi' THEN 1.0
                WHEN 'insufficient_bis_for_zs' THEN 2.0
                WHEN 'no_valid_zs' THEN 3.0
                WHEN 'ok' THEN 4.0
            END::double precision AS _czsc_status_code,
            c.daily_available_finished_bi_count::double precision AS _czsc_available_finished_bi_count,
            c.daily_recent_bi_count::double precision AS _czsc_recent_bi_count,
            CASE c.daily_last_bi_direction WHEN 'up' THEN 1.0 WHEN 'down' THEN -1.0 END::double precision AS _czsc_last_bi_direction_code,
            (c.daily_last_bi_start_date - DATE '1970-01-01')::double precision AS _czsc_last_bi_start_day,
            (c.daily_last_bi_end_date - DATE '1970-01-01')::double precision AS _czsc_last_bi_end_day,
            c.daily_last_bi_high::double precision AS _czsc_last_bi_high,
            c.daily_last_bi_low::double precision AS _czsc_last_bi_low,
            c.daily_last_bi_mid::double precision AS _czsc_last_bi_mid,
            (c.daily_latest_zs_start_date - DATE '1970-01-01')::double precision AS _czsc_latest_zs_start_day,
            (c.daily_latest_zs_end_date - DATE '1970-01-01')::double precision AS _czsc_latest_zs_end_day,
            c.daily_latest_zs_bi_count::double precision AS _czsc_latest_zs_bi_count,
            c.daily_latest_zs_zg::double precision AS _czsc_latest_zs_zg,
            c.daily_latest_zs_zd::double precision AS _czsc_latest_zs_zd,
            c.daily_latest_zs_zz::double precision AS _czsc_latest_zs_zz,
            (c.daily_recent_peak_date - DATE '1970-01-01')::double precision AS _czsc_recent_peak_day,
            c.daily_recent_peak_high::double precision AS _czsc_recent_peak_high,
            (c.daily_post_peak_first_bear_date - DATE '1970-01-01')::double precision AS _czsc_post_peak_first_bear_day,
            c.daily_post_peak_first_bear_open::double precision AS _czsc_post_peak_first_bear_open,
            c.daily_post_peak_first_bear_high::double precision AS _czsc_post_peak_first_bear_high,
            c.daily_post_peak_first_bear_low::double precision AS _czsc_post_peak_first_bear_low,
            c.daily_post_peak_first_bear_close::double precision AS _czsc_post_peak_first_bear_close,
            CASE WHEN c.daily_post_peak_first_bear_missing THEN 1.0 WHEN c.daily_post_peak_first_bear_missing = false THEN 0.0 END::double precision AS _czsc_post_peak_first_bear_missing
        FROM {{stock_stk_factor_pro}} s
        LEFT JOIN {{calc_daily_czsc_structure}} c
          ON c.ts_code = s.ts_code
         AND c.trade_date = s.trade_date
         AND c.source_dataset = 'stock_stk_factor_pro'
         AND c.calc_version = 'v3-macd-kdj-czsc-1'
        WHERE s.trade_date BETWEEN (SELECT start_date FROM query_params) AND (SELECT end_date FROM query_params)
        ";

pub(crate) const DB_NATIVE_PICK_DATE_EXTRAS_QUERY: &str = "
        WITH recent_trade_dates AS (
            SELECT trade_date
            FROM (
                SELECT DISTINCT trade_date
                FROM {{stock_stk_factor_pro}}
                WHERE trade_date <= $1
                ORDER BY trade_date DESC
                LIMIT 252
            ) d
        ),
        stock_moneyflow_recent AS (
            SELECT
                f.ts_code,
                max(f.net_mf_amount::double precision) FILTER (WHERE f.trade_date = $1) AS net_mf_amount,
                sum(f.net_mf_amount::double precision) FILTER (
                    WHERE f.trade_date >= (
                        SELECT min(trade_date)
                        FROM (SELECT trade_date FROM recent_trade_dates ORDER BY trade_date DESC LIMIT 5) recent5
                    )
                ) AS net_mf_d5_amount,
                max((f.buy_lg_amount - f.sell_lg_amount)::double precision) FILTER (WHERE f.trade_date = $1) AS buy_lg_amount,
                max((f.buy_md_amount - f.sell_md_amount)::double precision) FILTER (WHERE f.trade_date = $1) AS buy_md_amount,
                max((f.buy_sm_amount - f.sell_sm_amount)::double precision) FILTER (WHERE f.trade_date = $1) AS buy_sm_amount
            FROM {{stock_moneyflow}} f
            WHERE f.trade_date <= $1
              AND f.trade_date >= (SELECT min(trade_date) FROM recent_trade_dates)
            GROUP BY f.ts_code
        )
        SELECT
            s.ts_code,
            s.trade_date,
            -- czsc multiperiod begin
            __CZSC_MULTIPERIOD_PROJECTION__
            -- czsc multiperiod end
            -- stk_factor_pro begin
            s.close_qfq::double precision AS _stk_close_qfq,
            s.asi_qfq::double precision AS _stk_asi_qfq,
            s.asit_qfq::double precision AS _stk_asit_qfq,
            s.bias2_qfq::double precision AS _stk_bias2_qfq,
            s.bias3_qfq::double precision AS _stk_bias3_qfq,
            s.brar_ar_qfq::double precision AS _stk_brar_ar_qfq,
            s.brar_br_qfq::double precision AS _stk_brar_br_qfq,
            s.cci_qfq::double precision AS _stk_cci_qfq,
            s.cr_qfq::double precision AS _stk_cr_qfq,
            s.emv_qfq::double precision AS _stk_emv_qfq,
            s.maemv_qfq::double precision AS _stk_maemv_qfq,
            s.mass_qfq::double precision AS _stk_mass_qfq,
            s.ma_mass_qfq::double precision AS _stk_ma_mass_qfq,
            s.mfi_qfq::double precision AS _stk_mfi_qfq,
            s.psyma_qfq::double precision AS _stk_psyma_qfq,
            s.maroc_qfq::double precision AS _stk_maroc_qfq,
            s.trma_qfq::double precision AS _stk_trma_qfq,
            s.wr1_qfq::double precision AS _stk_wr1_qfq,
            s.updays::double precision AS _stk_updays,
            s.downdays::double precision AS _stk_downdays,
            s.lowdays::double precision AS _stk_lowdays,
            s.topdays::double precision AS _stk_topdays,
            s.dv_ttm::double precision AS _stk_dv_ttm,
            s.turnover_rate::double precision AS _stk_turnover_rate,
            s.volume_ratio::double precision AS _stk_volume_ratio,
            s.float_share::double precision AS _stk_float_share,
            s.bbi_qfq::double precision AS _stk_bbi_qfq,
            s.ma_qfq_5::double precision AS _stk_ma_qfq_5,
            s.ma_qfq_10::double precision AS _stk_ma_qfq_10,
            s.ma_qfq_20::double precision AS _stk_ma_qfq_20,
            s.ma_qfq_30::double precision AS _stk_ma_qfq_30,
            s.ma_qfq_60::double precision AS _stk_ma_qfq_60,
            s.ma_qfq_90::double precision AS _stk_ma_qfq_90,
            s.ma_qfq_250::double precision AS _stk_ma_qfq_250,
            s.ema_qfq_5::double precision AS _stk_ema_qfq_5,
            s.ema_qfq_10::double precision AS _stk_ema_qfq_10,
            s.ema_qfq_20::double precision AS _stk_ema_qfq_20,
            s.ema_qfq_30::double precision AS _stk_ema_qfq_30,
            s.ema_qfq_60::double precision AS _stk_ema_qfq_60,
            s.ema_qfq_90::double precision AS _stk_ema_qfq_90,
            s.ema_qfq_250::double precision AS _stk_ema_qfq_250,
            s.expma_12_qfq::double precision AS _stk_expma_12_qfq,
            s.expma_50_qfq::double precision AS _stk_expma_50_qfq,
            s.boll_upper_qfq::double precision AS _stk_boll_upper_qfq,
            s.boll_mid_qfq::double precision AS _stk_boll_mid_qfq,
            s.boll_lower_qfq::double precision AS _stk_boll_lower_qfq,
            s.ktn_upper_qfq::double precision AS _stk_ktn_upper_qfq,
            s.ktn_mid_qfq::double precision AS _stk_ktn_mid_qfq,
            s.ktn_down_qfq::double precision AS _stk_ktn_down_qfq,
            s.taq_up_qfq::double precision AS _stk_taq_up_qfq,
            s.taq_mid_qfq::double precision AS _stk_taq_mid_qfq,
            s.taq_down_qfq::double precision AS _stk_taq_down_qfq,
            s.xsii_td1_qfq::double precision AS _stk_xsii_td1_qfq,
            s.xsii_td2_qfq::double precision AS _stk_xsii_td2_qfq,
            s.xsii_td3_qfq::double precision AS _stk_xsii_td3_qfq,
            s.xsii_td4_qfq::double precision AS _stk_xsii_td4_qfq,
            s.atr_qfq::double precision AS _stk_atr_qfq,
            s.dfma_dif_qfq::double precision AS _stk_dfma_dif_qfq,
            s.dfma_difma_qfq::double precision AS _stk_dfma_difma_qfq,
            s.dpo_qfq::double precision AS _stk_dpo_qfq,
            s.madpo_qfq::double precision AS _stk_madpo_qfq,
            s.mtmma_qfq::double precision AS _stk_mtmma_qfq,
            s.free_share::double precision AS _stk_free_share,
            -- stk_factor_pro end
            s.amount::double precision AS amount,
            s.turnover_rate_f::double precision AS turnover_rate_f,
            s.volume_ratio::double precision AS volume_ratio,
            s.kdj_k_qfq::double precision AS kdj_k_qfq,
            s.kdj_d_qfq::double precision AS kdj_d_qfq,
            CASE
                WHEN s.kdj_k_qfq IS NOT NULL AND s.kdj_d_qfq IS NOT NULL
                THEN 3.0 * s.kdj_k_qfq::double precision - 2.0 * s.kdj_d_qfq::double precision
            END AS kdj_j_qfq,
            s.rsi_qfq_6::double precision AS rsi_qfq_6,
            s.rsi_qfq_12::double precision AS rsi_qfq_12,
            s.rsi_qfq_24::double precision AS rsi_qfq_24,
            s.boll_upper_qfq::double precision AS boll_upper_qfq,
            s.boll_mid_qfq::double precision AS boll_mid_qfq,
            s.boll_lower_qfq::double precision AS boll_lower_qfq,
            s.dmi_adxr_qfq::double precision AS dmi_adxr_qfq,
            s.dmi_adx_qfq::double precision AS dmi_adx_qfq,
            s.dmi_pdi_qfq::double precision AS dmi_pdi_qfq,
            s.dmi_mdi_qfq::double precision AS dmi_mdi_qfq,
            s.dmi_pdi_qfq::double precision - s.dmi_mdi_qfq::double precision AS dmi_pdi_mdi_spread_qfq,
            s.dmi_adx_qfq::double precision - s.dmi_adxr_qfq::double precision AS dmi_adx_adxr_gap_qfq,
            s.wr_qfq::double precision AS wr_qfq,
            s.mtm_qfq::double precision AS mtm_qfq,
            s.roc_qfq::double precision AS roc_qfq,
            s.trix_qfq::double precision AS trix_qfq,
            s.obv_qfq::double precision AS obv_qfq,
            s.vr_qfq::double precision AS vr_qfq,
            s.psy_qfq::double precision AS psy_qfq,
            s.bias1_qfq::double precision AS bias1_qfq,
            s.macd_dif_qfq::double precision AS tushare_macd_dif_qfq,
            s.macd_dea_qfq::double precision AS tushare_macd_dea_qfq,
            s.macd_qfq::double precision AS tushare_macd_qfq,
            s.pe::double precision AS pe,
            s.pe_ttm::double precision AS pe_ttm,
            s.pb::double precision AS pb,
            s.ps::double precision AS ps,
            s.ps_ttm::double precision AS ps_ttm,
            s.dv_ratio::double precision AS dv_ratio,
            s.total_mv::double precision AS total_mv,
            s.circ_mv::double precision AS circ_mv,
            s.total_share::double precision AS total_share,
            s.free_share::double precision AS free_share,
            a.daily_macd_dif_asof::double precision AS macd_daily_dif,
            a.daily_macd_dea_asof::double precision AS macd_daily_dea,
            a.daily_macd_hist_x2_asof::double precision / 2.0 AS macd_daily_hist,
            a.daily_macd_dea_pctile_asof::double precision AS macd_daily_dea_pctile,
            a.daily_macd_period_count::double precision AS macd_daily_period_count,
            a.weekly_macd_dif_asof::double precision AS macd_weekly_dif,
            a.weekly_macd_dea_asof::double precision AS macd_weekly_dea,
            a.weekly_macd_hist_x2_asof::double precision / 2.0 AS macd_weekly_hist,
            a.weekly_macd_dea_pctile_asof::double precision AS macd_weekly_dea_pctile,
            a.weekly_macd_period_count::double precision AS macd_weekly_period_count,
            a.monthly_macd_dif_asof::double precision AS macd_monthly_dif,
            a.monthly_macd_dea_asof::double precision AS macd_monthly_dea,
            a.monthly_macd_hist_x2_asof::double precision / 2.0 AS macd_monthly_hist,
            a.monthly_macd_dea_pctile_asof::double precision AS macd_monthly_dea_pctile,
            a.monthly_macd_period_count::double precision AS macd_monthly_period_count,
            a.weekly_kdj_k_asof::double precision AS kdj_weekly_k,
            a.weekly_kdj_d_asof::double precision AS kdj_weekly_d,
            a.weekly_kdj_j_asof::double precision AS kdj_weekly_j,
            a.monthly_kdj_k_asof::double precision AS kdj_monthly_k,
            a.monthly_kdj_d_asof::double precision AS kdj_monthly_d,
            a.monthly_kdj_j_asof::double precision AS kdj_monthly_j,
            r.ma25_qfq::double precision AS rolling_ma25_qfq,
            r.ma144_qfq::double precision AS rolling_ma144_qfq,
            r.ma220_qfq::double precision AS rolling_ma220_qfq,
            r.high_20_qfq::double precision AS rolling_high_20_qfq,
            r.close_to_20d_max_close_pct::double precision AS close_to_20d_max_close_pct,
            r.high_90_qfq::double precision AS rolling_high_90_qfq,
            r.low_90_qfq::double precision AS rolling_low_90_qfq,
            r.high_120_qfq::double precision AS rolling_high_120_qfq,
            r.low_120_qfq::double precision AS rolling_low_120_qfq,
            r.position_90d::double precision AS rolling_position_90d,
            r.position_120d::double precision AS rolling_position_120d,
            r.volume_ma5::double precision AS rolling_volume_ma5,
            r.volume_ma20::double precision AS rolling_volume_ma20,
            r.volume_to_ma5_ratio::double precision AS rolling_volume_to_ma5_ratio,
            r.volume_to_ma20_ratio::double precision AS rolling_volume_to_ma20_ratio,
            r.volume_ma5_to_ma20_ratio::double precision AS rolling_volume_ma5_to_ma20_ratio,
            r.turnover_rate_ma5::double precision AS rolling_turnover_rate_ma5,
            r.turnover_to_ma5_ratio::double precision AS rolling_turnover_to_ma5_ratio,
            r.range_compression_20d::double precision AS rolling_range_compression_20d,
            r.range_compression_40d::double precision AS rolling_range_compression_40d,
            smf.net_mf_amount AS stock_mf_net_amount,
            smf.net_mf_d5_amount AS stock_mf_net_d5_amount,
            smf.buy_lg_amount AS stock_mf_buy_lg_amount,
            CASE WHEN s.amount IS NOT NULL AND s.amount != 0 AND smf.buy_lg_amount IS NOT NULL
                 THEN smf.buy_lg_amount / (s.amount / 10.0) * 100.0 END AS stock_mf_buy_lg_amount_rate,
            smf.buy_md_amount AS stock_mf_buy_md_amount,
            CASE WHEN s.amount IS NOT NULL AND s.amount != 0 AND smf.buy_md_amount IS NOT NULL
                 THEN smf.buy_md_amount / (s.amount / 10.0) * 100.0 END AS stock_mf_buy_md_amount_rate,
            smf.buy_sm_amount AS stock_mf_buy_sm_amount,
            CASE WHEN s.amount IS NOT NULL AND s.amount != 0 AND smf.buy_sm_amount IS NOT NULL
                 THEN smf.buy_sm_amount / (s.amount / 10.0) * 100.0 END AS stock_mf_buy_sm_amount_rate,
            CASE
                WHEN s.amount IS NOT NULL AND s.amount != 0 AND smf.buy_lg_amount IS NOT NULL
                THEN smf.buy_lg_amount / (s.amount / 10.0) * 100.0
            END AS large_net_amount_to_amount_pct,
            CASE
                WHEN s.amount IS NOT NULL AND s.amount != 0 AND smf.buy_md_amount IS NOT NULL
                THEN smf.buy_md_amount / (s.amount / 10.0) * 100.0
            END AS mid_net_amount_to_amount_pct,
            CASE
                WHEN s.amount IS NOT NULL AND s.amount != 0 AND smf.buy_sm_amount IS NOT NULL
                THEN smf.buy_sm_amount / (s.amount / 10.0) * 100.0
            END AS small_net_amount_to_amount_pct,
            CASE
                WHEN s.amount IS NOT NULL AND s.amount != 0 AND smf.net_mf_amount IS NOT NULL
                THEN smf.net_mf_amount / (s.amount / 10.0) * 100.0
            END AS net_mf_amount_to_amount_pct
        FROM {{stock_stk_factor_pro}} s
        LEFT JOIN {{calc_daily_indicators}} a
          ON a.ts_code = s.ts_code
         AND a.trade_date = s.trade_date
         AND a.source_dataset = 'stock_stk_factor_pro'
         AND a.calc_version = 'v3-macd-kdj-czsc-1'
        LEFT JOIN {{calc_daily_rolling_factors}} r
          ON r.ts_code = s.ts_code
         AND r.trade_date = s.trade_date
         AND r.source_dataset = 'stock_stk_factor_pro'
         AND r.calc_version = 'v3-macd-kdj-czsc-1'
        LEFT JOIN {{calc_daily_czsc_structure}} c
          ON c.ts_code = s.ts_code
         AND c.trade_date = s.trade_date
         AND c.source_dataset = 'stock_stk_factor_pro'
         AND c.calc_version = 'v3-macd-kdj-czsc-1'
        LEFT JOIN stock_moneyflow_recent smf
          ON smf.ts_code = s.ts_code
        WHERE s.trade_date = $1
        ";

pub(crate) const DB_NATIVE_PREVIOUS_MONTH_MACD_QUERY: &str = "
        SELECT DISTINCT ON (a.ts_code)
            a.ts_code,
            a.trade_date,
            a.monthly_macd_hist_x2_asof::double precision / 2.0 AS macd_monthly_hist
        FROM {{calc_daily_indicators}} a
        WHERE a.trade_date >= (date_trunc('month', $1::date) - INTERVAL '1 month')::date
          AND a.trade_date < date_trunc('month', $1::date)::date
          AND a.source_dataset = 'stock_stk_factor_pro'
          AND a.calc_version = 'v3-macd-kdj-czsc-1'
        ORDER BY a.ts_code, a.trade_date DESC
        ";

pub(crate) const DB_NATIVE_SW_L2_EXTRAS_QUERY: &str = "
        WITH sample_stocks AS (
            SELECT DISTINCT
                ts_code,
                trade_date,
                pct_chg::double precision AS stock_pct_change
            FROM {{stock_stk_factor_pro}}
            WHERE trade_date = $1
        ),
        benchmark_definitions AS (
            SELECT * FROM (VALUES
                ('000016.SH', 'sse50'),
                ('000905.SH', 'csi500'),
                ('000688.SH', 'sci50'),
                ('930050.CSI', 'csi_a50'),
                ('000922.CSI', 'csi_dividend'),
                ('000300.SH', 'csi300'),
                ('399303.SZ', 'guozheng2000'),
                ('399006.SZ', 'chinext'),
                ('899050.BJ', 'bse50')
            ) AS definitions(index_code, context_alias)
        ),
        latest_weight_dates AS (
            SELECT
                w.index_code,
                max(w.trade_date) AS snapshot_date
            FROM {{index_weight}} w
            JOIN benchmark_definitions d
              ON d.index_code = w.index_code
            WHERE w.trade_date <= $1
            GROUP BY w.index_code
        ),
        weights_asof AS (
            SELECT
                w.index_code,
                w.con_code,
                max(w.weight)::double precision AS weight_pct
            FROM {{index_weight}} w
            JOIN latest_weight_dates d
              ON d.index_code = w.index_code
             AND d.snapshot_date = w.trade_date
            GROUP BY w.index_code, w.con_code
        ),
        market_context AS (
            SELECT
                s.ts_code,
                s.trade_date,
                'market'::text AS context_type,
                d.context_alias,
                CASE WHEN w.con_code IS NOT NULL THEN 1.0 ELSE 0.0 END::double precision AS member_flag,
                CASE WHEN w.con_code IS NOT NULL THEN coalesce(w.weight_pct, 0.0) ELSE 0.0 END::double precision AS weight_pct,
                coalesce(to_json(i), '{}')::text AS index_payload,
                coalesce(to_json(a), '{}')::text AS indicators_payload,
                coalesce(to_json(r), '{}')::text AS rolling_payload,
                coalesce(to_json(c), '{}')::text AS czsc_payload,
                '{}'::text AS moneyflow_payload,
                NULL::double precision AS industry_pct_change,
                NULL::double precision AS industry_net_amount,
                NULL::double precision AS stock_vs_industry_pct_change
            FROM sample_stocks s
            CROSS JOIN benchmark_definitions d
            LEFT JOIN weights_asof w
              ON w.index_code = d.index_code
             AND w.con_code = s.ts_code
            LEFT JOIN {{index_idx_factor_pro}} i
              ON i.ts_code = d.index_code
             AND i.trade_date = s.trade_date
            LEFT JOIN {{calc_daily_indicators}} a
              ON a.ts_code = d.index_code
             AND a.trade_date = s.trade_date
             AND a.source_dataset = 'index_idx_factor_pro'
             AND a.calc_version = 'v3-macd-kdj-czsc-1'
            LEFT JOIN {{calc_daily_rolling_factors}} r
              ON r.ts_code = d.index_code
             AND r.trade_date = s.trade_date
             AND r.source_dataset = 'index_idx_factor_pro'
             AND r.calc_version = 'v3-macd-kdj-czsc-1'
            LEFT JOIN {{calc_daily_czsc_structure}} c
              ON c.ts_code = d.index_code
             AND c.trade_date = s.trade_date
             AND c.source_dataset = 'index_idx_factor_pro'
             AND c.calc_version = 'v3-macd-kdj-czsc-1'
        ),
        sw_membership_candidates AS (
            SELECT
                s.ts_code,
                s.trade_date,
                s.stock_pct_change,
                m.l2_code AS industry_code,
                row_number() OVER (
                    PARTITION BY s.ts_code
                    ORDER BY m.in_date DESC NULLS LAST, m.l2_code ASC NULLS LAST
                ) AS member_rank
            FROM sample_stocks s
            LEFT JOIN {{index_sw_member}} m
              ON m.ts_code = s.ts_code
             AND m.l2_code IS NOT NULL
             AND s.trade_date >= m.in_date
             AND (m.out_date IS NULL OR s.trade_date < m.out_date)
        ),
        sw_membership AS (
            SELECT *
            FROM sw_membership_candidates
            WHERE member_rank = 1
        ),
        industry_context AS (
            SELECT
                s.ts_code,
                s.trade_date,
                'industry'::text AS context_type,
                'sw_l2_main'::text AS context_alias,
                CASE WHEN m.industry_code IS NOT NULL THEN 1.0 ELSE 0.0 END::double precision AS member_flag,
                0.0::double precision AS weight_pct,
                coalesce(to_json(i), '{}')::text AS index_payload,
                coalesce(to_json(a), '{}')::text AS indicators_payload,
                coalesce(to_json(r), '{}')::text AS rolling_payload,
                coalesce(to_json(c), '{}')::text AS czsc_payload,
                coalesce(to_json(mf), '{}')::text AS moneyflow_payload,
                i.pct_change::double precision AS industry_pct_change,
                mf.main_net_amount::double precision AS industry_net_amount,
                CASE
                    WHEN m.industry_code IS NOT NULL
                     AND s.stock_pct_change IS NOT NULL
                     AND i.pct_change IS NOT NULL
                    THEN s.stock_pct_change - i.pct_change
                END::double precision AS stock_vs_industry_pct_change
            FROM sw_membership m
            JOIN sample_stocks s
              ON s.ts_code = m.ts_code
             AND s.trade_date = m.trade_date
            LEFT JOIN {{index_idx_factor_pro}} i
              ON i.ts_code = m.industry_code
             AND i.trade_date = s.trade_date
            LEFT JOIN {{calc_daily_indicators}} a
              ON a.ts_code = m.industry_code
             AND a.trade_date = s.trade_date
             AND a.source_dataset = 'index_idx_factor_pro'
             AND a.calc_version = 'v3-macd-kdj-czsc-1'
            LEFT JOIN {{calc_daily_rolling_factors}} r
              ON r.ts_code = m.industry_code
             AND r.trade_date = s.trade_date
             AND r.source_dataset = 'index_idx_factor_pro'
             AND r.calc_version = 'v3-macd-kdj-czsc-1'
            LEFT JOIN {{calc_daily_czsc_structure}} c
              ON c.ts_code = m.industry_code
             AND c.trade_date = s.trade_date
             AND c.source_dataset = 'index_idx_factor_pro'
             AND c.calc_version = 'v3-macd-kdj-czsc-1'
            LEFT JOIN {{calc_daily_industry_moneyflow}} mf
              ON mf.industry_code = m.industry_code
             AND mf.trade_date = s.trade_date
             AND mf.source_dataset = 'stock_moneyflow'
             AND mf.calc_version = 'sw2021-l2-v1'
        )
        SELECT * FROM market_context
        UNION ALL
        SELECT * FROM industry_context
        ORDER BY ts_code, trade_date, context_type, context_alias
        ";

pub(crate) const PREVIOUS_TRADE_DATE_QUERY: &str = "
        SELECT max(trade_date) AS trade_date
        FROM stock_stk_factor_pro
        WHERE trade_date < $1
        ";

pub(crate) const STOCK_PERIOD_MACD_STATE_QUERY: &str = "
        SELECT DISTINCT ON (p.ts_code, p.period_type)
            p.ts_code,
            p.period_type,
            p.macd_ema12::double precision AS ema12,
            p.macd_ema26::double precision AS ema26,
            p.macd_dea::double precision AS dea,
            p.macd_period_count::integer AS period_count
        FROM calc_indicator_state p
        WHERE p.source_dataset = 'stock_stk_factor_pro'
          AND p.ts_code = ANY($1)
          AND (
              (p.period_type = 'daily' AND p.period_end_date < $2)
              OR (p.period_type = 'weekly' AND p.period_end_date < date_trunc('week', $2::date)::date)
              OR (p.period_type = 'monthly' AND p.period_end_date < date_trunc('month', $2::date)::date)
          )
          AND p.calc_version = 'v3-macd-kdj-czsc-1'
          AND p.macd_period_count IS NOT NULL
        ORDER BY p.ts_code, p.period_type, p.period_end_date DESC
        ";

pub(crate) const STOCK_BASIC_INFO_QUERY: &str = "
        WITH requested AS (
            SELECT unnest($1::text[]) AS ts_code
        )
        SELECT
            r.ts_code,
            NULLIF(trim(s.name), '') AS name
        FROM requested r
        LEFT JOIN stock_basic s ON s.ts_code = r.ts_code
        ORDER BY r.ts_code ASC
        ";

pub(crate) const SW_L2_INDUSTRY_QUERY: &str = "
        WITH requested AS (
            SELECT unnest($1::text[]) AS ts_code
        )
        SELECT DISTINCT ON (r.ts_code)
            r.ts_code,
            m.l2_name AS industry
        FROM requested r
        JOIN index_sw_member m ON m.ts_code = r.ts_code
        WHERE m.in_date <= CURRENT_DATE
          AND (m.out_date IS NULL OR CURRENT_DATE < m.out_date)
          AND NULLIF(trim(m.l2_name), '') IS NOT NULL
        ORDER BY r.ts_code, m.in_date DESC NULLS LAST
        ";

pub(crate) const STOCK_DAILY_MACD_DEA_PCTILE_QUERY: &str = "
    WITH live_targets AS (
        SELECT unnest($1::VARCHAR[]) AS ts_code, unnest($2::DOUBLE[]) AS live_dea
    ),
    hist AS (
        SELECT s.ts_code, COALESCE(a.daily_macd_dea_asof, s.macd_dea_qfq)::DOUBLE AS hist_dea
        FROM stock_stk_factor_pro s
        LEFT JOIN calc_daily_indicators a
          ON a.ts_code = s.ts_code
         AND a.trade_date = s.trade_date
         AND a.source_dataset = 'stock_stk_factor_pro'
         AND a.calc_version = 'v3-macd-kdj-czsc-1'
        WHERE s.trade_date < $3
    )
    SELECT t.ts_code,
           (COUNT(*) FILTER (WHERE h.hist_dea <= t.live_dea)::DOUBLE + 1.0)
             / (COUNT(h.hist_dea)::DOUBLE + 1.0) AS macd_daily_dea_pctile
    FROM live_targets t
    LEFT JOIN hist h ON h.ts_code = t.ts_code AND isfinite(h.hist_dea)
    GROUP BY t.ts_code, t.live_dea
";

pub(crate) const EMPTY_DAILY_MACD_DEA_ASOF_RELATION: &str = "(
    SELECT NULL::VARCHAR AS ts_code, NULL::DATE AS trade_date, NULL::VARCHAR AS source_dataset,
           NULL::VARCHAR AS calc_version, NULL::DOUBLE AS daily_macd_dea_asof
    WHERE FALSE
)";

pub(crate) const INDEX_HISTORY_QUERY: &str = "
        SELECT
            ts_code,
            trade_date,
            open::double precision AS open,
            high::double precision AS high,
            low::double precision AS low,
            close::double precision AS close,
            vol::double precision AS vol
        FROM daily_index
        WHERE ts_code = $1
          AND trade_date BETWEEN $2 AND $3
        ORDER BY trade_date ASC
        ";

pub const CACHE_TRADE_CALENDAR_QUERY: &str =
    "SELECT trade_date FROM cache_trade_calendar ORDER BY trade_date ASC";

pub const STOCK_TRADE_CALENDAR_QUERY: &str =
    "SELECT DISTINCT trade_date FROM stock_stk_factor_pro ORDER BY trade_date ASC";

pub const STOCK_QFQ_OHLC_HISTORY_QUERY: &str = r#"
    SELECT s.ts_code, s.trade_date, s.open_qfq::DOUBLE AS open_qfq,
           s.high_qfq::DOUBLE AS high_qfq, s.low_qfq::DOUBLE AS low_qfq,
           s.close_qfq::DOUBLE AS close_qfq
    FROM stock_stk_factor_pro s
    {calendar_join}
    WHERE s.ts_code = ANY($1) AND s.trade_date < $2
    ORDER BY s.ts_code ASC, s.trade_date ASC
"#;

pub(crate) const STOCK_RAW_CLOSES_QUERY: &str = "
    SELECT ts_code, trade_date, close::DOUBLE AS close
    FROM stock_stk_factor_pro
    WHERE ts_code = ANY($1) AND trade_date BETWEEN $2 AND $3 AND close IS NOT NULL
";

pub struct StockCacheQueryBuilder;

impl StockCacheQueryBuilder {
    pub fn pick_date_extras_query() -> String {
        let begin_marker = "-- czsc multiperiod begin";
        let end_marker = "-- czsc multiperiod end";
        let begin = DB_NATIVE_PICK_DATE_EXTRAS_QUERY
            .find(begin_marker)
            .expect("pick-date extras query must have the CZSC projection begin marker");
        let end = DB_NATIVE_PICK_DATE_EXTRAS_QUERY
            .find(end_marker)
            .expect("pick-date extras query must have the CZSC projection end marker");
        let end = end + end_marker.len();
        let generated_projection = Self::czsc_multiperiod_projection();
        let projection = generated_projection
            .trim_start_matches("-- czsc multiperiod begin")
            .trim_end_matches("-- czsc multiperiod end")
            .trim();
        format!(
            "{}{}\n{}\n{}{}",
            &DB_NATIVE_PICK_DATE_EXTRAS_QUERY[..begin],
            begin_marker,
            projection,
            end_marker,
            &DB_NATIVE_PICK_DATE_EXTRAS_QUERY[end..]
        )
    }

    pub fn czsc_multiperiod_projection() -> String {
        let fields = [
            (
                "snapshot_available",
                "CASE WHEN c.ts_code IS NOT NULL THEN 1.0 ELSE 0.0 END::double precision",
            ),
            ("period_complete", "c.{p}_period_complete::double precision"),
            (
                "source_bar_valid",
                "CASE WHEN c.{p}_source_bar_valid THEN 1.0 WHEN c.{p}_source_bar_valid = false THEN 0.0 END::double precision",
            ),
            (
                "status_code",
                "CASE c.{p}_status WHEN 'invalid_source_bar' THEN 0.0 WHEN 'no_finished_bi' THEN 1.0 WHEN 'insufficient_bis_for_zs' THEN 2.0 WHEN 'no_valid_zs' THEN 3.0 WHEN 'ok' THEN 4.0 END::double precision",
            ),
            (
                "available_finished_bi_count",
                "c.{p}_available_finished_bi_count::double precision",
            ),
            ("recent_bi_count", "c.{p}_recent_bi_count::double precision"),
            (
                "last_bi_direction_code",
                "CASE c.{p}_last_bi_direction WHEN 'up' THEN 1.0 WHEN 'down' THEN -1.0 END::double precision",
            ),
            (
                "last_bi_start_day",
                "(c.{p}_last_bi_start_date - DATE '1970-01-01')::double precision",
            ),
            (
                "last_bi_end_day",
                "(c.{p}_last_bi_end_date - DATE '1970-01-01')::double precision",
            ),
            ("last_bi_high", "c.{p}_last_bi_high::double precision"),
            ("last_bi_low", "c.{p}_last_bi_low::double precision"),
            ("last_bi_mid", "c.{p}_last_bi_mid::double precision"),
            (
                "latest_zs_start_day",
                "(c.{p}_latest_zs_start_date - DATE '1970-01-01')::double precision",
            ),
            (
                "latest_zs_end_day",
                "(c.{p}_latest_zs_end_date - DATE '1970-01-01')::double precision",
            ),
            (
                "latest_zs_bi_count",
                "c.{p}_latest_zs_bi_count::double precision",
            ),
            ("latest_zs_zg", "c.{p}_latest_zs_zg::double precision"),
            ("latest_zs_zd", "c.{p}_latest_zs_zd::double precision"),
            ("latest_zs_zz", "c.{p}_latest_zs_zz::double precision"),
            (
                "recent_peak_day",
                "(c.{p}_recent_peak_date - DATE '1970-01-01')::double precision",
            ),
            (
                "recent_peak_high",
                "c.{p}_recent_peak_high::double precision",
            ),
            (
                "post_peak_first_bear_day",
                "(c.{p}_post_peak_first_bear_date - DATE '1970-01-01')::double precision",
            ),
            (
                "post_peak_first_bear_open",
                "c.{p}_post_peak_first_bear_open::double precision",
            ),
            (
                "post_peak_first_bear_high",
                "c.{p}_post_peak_first_bear_high::double precision",
            ),
            (
                "post_peak_first_bear_low",
                "c.{p}_post_peak_first_bear_low::double precision",
            ),
            (
                "post_peak_first_bear_close",
                "c.{p}_post_peak_first_bear_close::double precision",
            ),
            (
                "post_peak_first_bear_missing",
                "CASE WHEN c.{p}_post_peak_first_bear_missing THEN 1.0 WHEN c.{p}_post_peak_first_bear_missing = false THEN 0.0 END::double precision",
            ),
        ];
        let mut sql = String::from("-- czsc multiperiod begin\n");
        for period in ["daily", "weekly", "monthly"] {
            for (alias, expression) in fields {
                let expression = expression.replace("{p}", period);
                let output_alias = if period == "daily" {
                    format!("_czsc_{alias}")
                } else {
                    format!("_czsc_{period}_{alias}")
                };
                sql.push_str(&format!("{expression} AS {output_alias},\n"));
            }
        }
        sql.push_str("-- czsc multiperiod end");
        sql
    }
}

#[cfg(test)]
mod tests {
    use super::StockCacheQueryBuilder;

    #[test]
    fn czsc_projection_generates_matching_aliases_for_three_periods() {
        let projection = StockCacheQueryBuilder::czsc_multiperiod_projection();
        let suffixes = [
            "snapshot_available",
            "period_complete",
            "source_bar_valid",
            "status_code",
            "available_finished_bi_count",
            "recent_bi_count",
            "last_bi_direction_code",
            "last_bi_start_day",
            "last_bi_end_day",
            "last_bi_high",
            "last_bi_low",
            "last_bi_mid",
            "latest_zs_start_day",
            "latest_zs_end_day",
            "latest_zs_bi_count",
            "latest_zs_zg",
            "latest_zs_zd",
            "latest_zs_zz",
            "recent_peak_day",
            "recent_peak_high",
            "post_peak_first_bear_day",
            "post_peak_first_bear_open",
            "post_peak_first_bear_high",
            "post_peak_first_bear_low",
            "post_peak_first_bear_close",
            "post_peak_first_bear_missing",
        ];
        let aliases = ["daily", "weekly", "monthly"].map(|period| {
            suffixes
                .iter()
                .map(|suffix| {
                    if period == "daily" {
                        format!("_czsc_{suffix}")
                    } else {
                        format!("_czsc_{period}_{suffix}")
                    }
                })
                .collect::<Vec<_>>()
        });

        assert!(projection.starts_with("-- czsc multiperiod begin"));
        assert!(projection.ends_with("-- czsc multiperiod end"));
        for period_aliases in aliases {
            for alias in period_aliases {
                assert!(projection.contains(&format!("AS {alias}")), "{alias}");
            }
        }
        let query = StockCacheQueryBuilder::pick_date_extras_query();
        assert_eq!(query.matches("-- czsc multiperiod begin").count(), 1);
        assert_eq!(query.matches("-- czsc multiperiod end").count(), 1);
    }
}
