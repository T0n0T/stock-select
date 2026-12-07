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

/// 方法到因子 Family 的编译期静态组合映射。
///
/// 本仓库不引入全局可变注册表或动态插件加载；历史因子始终经由
/// `FactorProfile::history_families()` 按固定顺序装配并由 `FactorPipeline` 执行。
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
pub(crate) fn validate_profile_composition(profile: FactorProfile) -> Vec<String> {
    use std::collections::BTreeSet;

    let mut errors = Vec::new();
    let method = profile.method;
    if profile.name != method.as_str() {
        errors.push(format!(
            "{method}: profile name {} does not match method",
            profile.name
        ));
    }

    let family_ids: Vec<&'static str> = profile
        .history_families()
        .map(|family| family.id())
        .collect();
    let mut seen = BTreeSet::new();
    for &id in &family_ids {
        if !seen.insert(id) {
            errors.push(format!("{method}: duplicate family {id} in profile"));
        }
    }

    let (expected_semantic, forbidden_semantic) = match method {
        Method::B2 => ("b2_semantic", "ma25_semantic"),
        Method::Scm | Method::Pbm => ("ma25_semantic", "b2_semantic"),
    };
    if !seen.contains(expected_semantic) {
        errors.push(format!("{method}: missing {expected_semantic} in profile"));
    }
    if seen.contains(forbidden_semantic) {
        errors.push(format!(
            "{method}: unexpected {forbidden_semantic} in profile"
        ));
    }

    let expected_tail: Vec<&'static str> = FINAL_HISTORY_FAMILIES
        .iter()
        .map(|family| family.id())
        .collect();
    if family_ids.len() < expected_tail.len()
        || family_ids[family_ids.len() - expected_tail.len()..] != expected_tail[..]
    {
        errors.push(format!(
            "{method}: profile tail does not end with {expected_tail:?}"
        ));
    }

    errors
}

#[cfg(test)]
pub(crate) fn validate_registered_profiles() -> Vec<String> {
    use std::collections::BTreeSet;

    use crate::factors::family::{ALL_FACTOR_FAMILIES, validate_family_catalog};

    let mut errors = validate_family_catalog(ALL_FACTOR_FAMILIES);
    let catalog_ids: BTreeSet<&'static str> = ALL_FACTOR_FAMILIES
        .iter()
        .map(|family| family.id())
        .collect();
    let mut reachable = BTreeSet::new();

    for method in [Method::B2, Method::Scm, Method::Pbm] {
        let profile = factor_profile_for_method(method);
        errors.extend(validate_profile_composition(profile));
        for family in profile.history_families() {
            let id = family.id();
            if !catalog_ids.contains(id) {
                errors.push(format!(
                    "{method}: profile family {id} is missing from ALL_FACTOR_FAMILIES"
                ));
            }
            reachable.insert(id);
        }
    }

    for &id in catalog_ids.difference(&reachable) {
        errors.push(format!(
            "factor family {id} in ALL_FACTOR_FAMILIES is unused by all registered methods"
        ));
    }

    errors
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

    #[test]
    fn static_family_catalog_and_registered_profiles_have_unique_ids_and_full_coverage() {
        use crate::factors::family::{ALL_FACTOR_FAMILIES, validate_family_catalog};

        assert_eq!(ALL_FACTOR_FAMILIES.len(), 15);
        assert_eq!(
            validate_family_catalog(ALL_FACTOR_FAMILIES),
            Vec::<String>::new()
        );
        assert_eq!(validate_registered_profiles(), Vec::<String>::new());
    }

    #[test]
    fn catalog_validators_detect_duplicate_family_ids_and_invalid_method_compositions() {
        use crate::factors::family::{
            B2_SEMANTIC_FAMILY, MA_SUPPORT_FAMILY, MA25_SEMANTIC_FAMILY, validate_family_catalog,
        };

        let duplicate_errors = validate_family_catalog(&[&MA_SUPPORT_FAMILY, &MA_SUPPORT_FAMILY]);
        assert_eq!(duplicate_errors, ["duplicate factor family id: ma_support"]);

        let wrong_b2 = FactorProfile {
            method: Method::B2,
            name: "b2",
            bundles: MA25_FACTOR_BUNDLES,
        };
        let b2_errors = validate_profile_composition(wrong_b2);
        assert!(
            b2_errors
                .iter()
                .any(|err| err.contains("missing b2_semantic")),
            "expected missing b2_semantic error, got {b2_errors:?}"
        );
        assert!(
            b2_errors
                .iter()
                .any(|err| err.contains("unexpected ma25_semantic")),
            "expected unexpected ma25_semantic error, got {b2_errors:?}"
        );

        let duplicate_bundle = FactorProfile {
            method: Method::Scm,
            name: "scm",
            bundles: &[
                FactorBundle::RawCommon,
                FactorBundle::Ma25Position,
                FactorBundle::Ma25Position,
                FactorBundle::Ma25Semantic,
            ],
        };
        let dup_bundle_errors = validate_profile_composition(duplicate_bundle);
        assert!(
            dup_bundle_errors
                .iter()
                .any(|err| err.contains("duplicate family ma25_position")),
            "expected duplicate family error, got {dup_bundle_errors:?}"
        );

        let _ = (&B2_SEMANTIC_FAMILY, &MA25_SEMANTIC_FAMILY);
    }
}
