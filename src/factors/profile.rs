use crate::factors::family::{
    B2_SEMANTIC_FAMILIES, DB_EXTRAS_FAMILY, FactorFamily, MA25_POSITION_FAMILIES,
    MA25_SEMANTIC_FAMILIES, RAW_COMMON_FAMILIES, SCHEMA_ALIAS_FAMILY, STK_FACTOR_PRO_FAMILY,
};
use crate::model::Method;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FactorBundle {
    RawCommon,
    Ma25Position,
    B2Semantic,
    Ma25Semantic,
}

impl FactorBundle {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RawCommon => "raw_common",
            Self::Ma25Position => "ma25_position",
            Self::B2Semantic => "b2_semantic",
            Self::Ma25Semantic => "ma25_semantic",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FactorProfile {
    pub method: Method,
    pub name: &'static str,
    pub bundles: &'static [FactorBundle],
}

impl FactorProfile {
    pub fn bundle_names(&self) -> Vec<&'static str> {
        self.bundles.iter().map(|bundle| bundle.as_str()).collect()
    }

    /// The families selected by the profile's named bundles.
    pub fn families(&self) -> Vec<&'static dyn FactorFamily> {
        self.bundle_families().collect()
    }

    /// The complete history calculation in execution order.
    pub fn history_families(&self) -> impl Iterator<Item = &'static dyn FactorFamily> {
        self.bundle_families()
            .chain(FINAL_HISTORY_FAMILIES.iter().copied())
    }

    fn bundle_families(&self) -> impl Iterator<Item = &'static dyn FactorFamily> {
        self.bundles
            .iter()
            .flat_map(|bundle| match bundle {
                FactorBundle::RawCommon => RAW_COMMON_FAMILIES,
                FactorBundle::Ma25Position => MA25_POSITION_FAMILIES,
                FactorBundle::B2Semantic => B2_SEMANTIC_FAMILIES,
                FactorBundle::Ma25Semantic => MA25_SEMANTIC_FAMILIES,
            })
            .copied()
    }
}

const FINAL_HISTORY_FAMILIES: &[&dyn FactorFamily] = &[
    &DB_EXTRAS_FAMILY,
    &STK_FACTOR_PRO_FAMILY,
    &SCHEMA_ALIAS_FAMILY,
];

const B2_FACTOR_BUNDLES: &[FactorBundle] = &[
    FactorBundle::RawCommon,
    FactorBundle::Ma25Position,
    FactorBundle::B2Semantic,
];

const MA25_FACTOR_BUNDLES: &[FactorBundle] = &[
    FactorBundle::RawCommon,
    FactorBundle::Ma25Position,
    FactorBundle::Ma25Semantic,
];

pub fn factor_profile_for_method(method: Method) -> FactorProfile {
    match method {
        Method::B2 => FactorProfile {
            method,
            name: "b2",
            bundles: B2_FACTOR_BUNDLES,
        },
        Method::Scm | Method::Pbm => FactorProfile {
            method,
            name: method.as_str(),
            bundles: MA25_FACTOR_BUNDLES,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn b2_and_ma25_methods_select_their_semantic_bundle() {
        let b2 = factor_profile_for_method(Method::B2);
        let scm = factor_profile_for_method(Method::Scm);
        let pbm = factor_profile_for_method(Method::Pbm);

        assert_eq!(
            b2.bundle_names(),
            vec!["raw_common", "ma25_position", "b2_semantic"]
        );
        assert_eq!(
            scm.bundle_names(),
            vec!["raw_common", "ma25_position", "ma25_semantic"]
        );
        assert_eq!(pbm.bundle_names(), scm.bundle_names());
        assert_eq!(b2.name, "b2");
        assert_eq!(scm.name, "scm");
        assert_eq!(pbm.name, "pbm");
    }

    #[test]
    fn profiles_expose_the_matching_family_sets() {
        let b2 = factor_profile_for_method(Method::B2).families();
        let scm = factor_profile_for_method(Method::Scm).families();
        let b2_ids = b2.iter().map(|family| family.id()).collect::<Vec<_>>();
        let scm_ids = scm.iter().map(|family| family.id()).collect::<Vec<_>>();

        assert!(b2_ids.contains(&"b2_semantic"));
        assert!(!b2_ids.contains(&"ma25_semantic"));
        assert!(scm_ids.contains(&"ma25_semantic"));
        assert!(!scm_ids.contains(&"b2_semantic"));
        assert_eq!(b2_ids.len(), 11);
        assert_eq!(scm_ids.len(), 11);
    }

    #[test]
    fn history_families_preserve_execution_order_for_each_method() {
        for (method, semantic_family) in [
            (Method::B2, "b2_semantic"),
            (Method::Scm, "ma25_semantic"),
            (Method::Pbm, "ma25_semantic"),
        ] {
            let profile = factor_profile_for_method(method);
            let family_ids: Vec<_> = profile
                .history_families()
                .map(|family| family.id())
                .collect();

            assert_eq!(
                family_ids,
                [
                    "candlestick_reclaim",
                    "ma_support",
                    "zx_pullback",
                    "price_position",
                    "volume_turnover",
                    "macd_numeric",
                    "range_compression",
                    "abnormal_volume",
                    "czsc",
                    "ma25_position",
                    semantic_family,
                    "db_extras",
                    "stk_factor_pro",
                    "schema_alias",
                ],
                "{method:?}"
            );
        }
    }
}
