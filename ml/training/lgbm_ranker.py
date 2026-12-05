"""Compatibility alias for ``ml.training.legacy.lgbm_ranker``."""
from __future__ import annotations

import sys as _sys
from ml.training.legacy import lgbm_ranker as _impl

_sys.modules[__name__] = _impl
