//! 推理侧批量横截面特征预处理（与 Python `ml/training/preprocessing.py` 严格同口径）。

use crate::engine::inference::BuiltFeatureVector;

pub const DEFAULT_ZSCORE_CLIP: f64 = 3.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreprocessMode {
    None,
    DayRank,
    DayZscore,
}

impl PreprocessMode {
    pub fn parse(value: &str) -> anyhow::Result<Self> {
        match value.trim() {
            "" | "none" => Ok(Self::None),
            "day_rank" => Ok(Self::DayRank),
            "day_zscore" => Ok(Self::DayZscore),
            other => anyhow::bail!("unsupported model preprocess mode: {other}"),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::DayRank => "day_rank",
            Self::DayZscore => "day_zscore",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BatchPreprocessor {
    mode: PreprocessMode,
    zscore_clip: f64,
}

impl BatchPreprocessor {
    pub fn from_name(name: &str) -> anyhow::Result<Self> {
        Ok(Self {
            mode: PreprocessMode::parse(name)?,
            zscore_clip: DEFAULT_ZSCORE_CLIP,
        })
    }

    pub fn mode(&self) -> PreprocessMode {
        self.mode
    }

    pub fn transform_batch(&self, vectors: &mut [BuiltFeatureVector], numeric_count: usize) {
        if self.mode == PreprocessMode::None || vectors.is_empty() || numeric_count == 0 {
            return;
        }
        let max_cols = vectors
            .iter()
            .map(|row| row.values.len().min(row.feature_names.len()))
            .min()
            .unwrap_or(0);
        let cols = numeric_count.min(max_cols);

        for col_idx in 0..cols {
            let mut valid: Vec<(usize, f64)> = Vec::with_capacity(vectors.len());
            for (row_idx, row) in vectors.iter().enumerate() {
                let col_name = &row.feature_names[col_idx];
                let is_missing = row
                    .missing_numeric_features
                    .iter()
                    .any(|missing| missing == col_name);
                let value = row.values[col_idx];
                if !is_missing && value.is_finite() {
                    valid.push((row_idx, value));
                }
            }
            for row in vectors.iter_mut() {
                row.values[col_idx] = 0.0;
            }
            match self.mode {
                PreprocessMode::None => unreachable!(),
                PreprocessMode::DayRank => apply_day_rank(vectors, col_idx, &mut valid),
                PreprocessMode::DayZscore => {
                    apply_day_zscore(vectors, col_idx, &valid, self.zscore_clip);
                }
            }
        }
    }
}

fn apply_day_rank(vectors: &mut [BuiltFeatureVector], col_idx: usize, valid: &mut [(usize, f64)]) {
    let n = valid.len();
    if n <= 1 {
        return;
    }
    valid.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    let denom = (n - 1) as f64;
    let mut start = 0;
    while start < n {
        let mut end = start + 1;
        while end < n && valid[end].1 == valid[start].1 {
            end += 1;
        }
        let avg_rank = (start + end - 1) as f64 / 2.0;
        let scaled = 2.0 * (avg_rank / denom) - 1.0;
        for &(row_idx, _) in &valid[start..end] {
            vectors[row_idx].values[col_idx] = scaled;
        }
        start = end;
    }
}

fn apply_day_zscore(
    vectors: &mut [BuiltFeatureVector],
    col_idx: usize,
    valid: &[(usize, f64)],
    clip: f64,
) {
    let n = valid.len();
    if n < 2 {
        return;
    }
    let mean = valid.iter().map(|&(_, v)| v).sum::<f64>() / n as f64;
    let variance = valid
        .iter()
        .map(|&(_, v)| {
            let diff = v - mean;
            diff * diff
        })
        .sum::<f64>()
        / n as f64;
    let std = variance.sqrt();
    if !std.is_finite() || std <= 1e-12 {
        return;
    }
    for &(row_idx, v) in valid {
        let z = ((v - mean) / std).clamp(-clip, clip);
        vectors[row_idx].values[col_idx] = z;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vec_row(values: Vec<f64>, missing: Vec<&str>) -> BuiltFeatureVector {
        let feature_names = (0..values.len()).map(|i| format!("f{i}")).collect();
        BuiltFeatureVector {
            feature_names,
            values,
            missing_numeric_features: missing.into_iter().map(str::to_string).collect(),
        }
    }

    #[test]
    fn none_mode_leaves_vectors_untouched() {
        let pp = BatchPreprocessor::from_name("none").unwrap();
        let mut batch = vec![
            vec_row(vec![10.0, 20.0], vec![]),
            vec_row(vec![0.0, 30.0], vec!["f0"]),
        ];
        let original = batch.clone();
        pp.transform_batch(&mut batch, 2);
        assert_eq!(batch, original);
    }

    #[test]
    fn day_rank_computes_average_ranks_ignoring_missing_and_leaves_categoricals_untouched() {
        let pp = BatchPreprocessor::from_name("day_rank").unwrap();
        // f0: [10, 20, 20, MISSING, 40] -> valid values [10, 20, 20, 40]
        // sorted ranks (0..3): 10 -> 0.0 (-1.0), 20 -> 1.5 (0.0), 20 -> 1.5 (0.0), 40 -> 3.0 (+1.0), missing -> 0.0
        // f1 is categorical (numeric_count = 1), must remain untouched.
        let mut batch = vec![
            vec_row(vec![10.0, 1.0], vec![]),
            vec_row(vec![20.0, 0.0], vec![]),
            vec_row(vec![20.0, 1.0], vec![]),
            vec_row(vec![0.0, 0.0], vec!["f0"]),
            vec_row(vec![40.0, 1.0], vec![]),
        ];
        pp.transform_batch(&mut batch, 1);

        let expected_f0 = [-1.0, 0.0, 0.0, 0.0, 1.0];
        let expected_f1 = [1.0, 0.0, 1.0, 0.0, 1.0];
        for (i, row) in batch.iter().enumerate() {
            assert!(
                (row.values[0] - expected_f0[i]).abs() < 1e-12,
                "row {i}: {}",
                row.values[0]
            );
            assert_eq!(row.values[1], expected_f1[i]);
        }
    }

    #[test]
    fn day_zscore_standardizes_clips_and_handles_missing_and_constant_columns() {
        let pp = BatchPreprocessor::from_name("day_zscore").unwrap();
        // f0: valid [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 100.0] -> outlier z = 3.0 exactly!
        // f1: constant [5.0, 5.0, ...] -> all 0.0
        // Add one missing row on f0 so missing does not alter mean/std of the 10 valid rows.
        let mut batch: Vec<BuiltFeatureVector> =
            (0..9).map(|_| vec_row(vec![0.0, 5.0], vec![])).collect();
        batch.push(vec_row(vec![100.0, 5.0], vec![]));
        batch.push(vec_row(vec![0.0, 5.0], vec!["f0"]));

        pp.transform_batch(&mut batch, 2);

        // For 9 zeros and 1 hundred: mean = 10, std = sqrt((9*100 + 8100)/10) = 30.
        // 0 -> -1/3, 100 -> +3.0 (at clip boundary), missing -> 0.0.
        for row in &batch[0..9] {
            assert!((row.values[0] - (-1.0 / 3.0)).abs() < 1e-12);
            assert_eq!(row.values[1], 0.0);
        }
        assert!((batch[9].values[0] - 3.0).abs() < 1e-12);
        assert_eq!(batch[10].values[0], 0.0);
    }

    #[test]
    fn single_valid_row_maps_to_neutral_zero_in_both_modes() {
        for mode in ["day_rank", "day_zscore"] {
            let pp = BatchPreprocessor::from_name(mode).unwrap();
            let mut batch = vec![vec_row(vec![42.0], vec![]), vec_row(vec![0.0], vec!["f0"])];
            pp.transform_batch(&mut batch, 1);
            assert_eq!(batch[0].values[0], 0.0);
            assert_eq!(batch[1].values[0], 0.0);
        }
    }

    #[test]
    fn unknown_preprocess_mode_is_rejected() {
        assert!(BatchPreprocessor::from_name("invalid_mode").is_err());
    }
}
