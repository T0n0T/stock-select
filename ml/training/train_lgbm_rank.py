"""Compatibility alias for ``ml.training.legacy.train_lgbm_rank``."""
from __future__ import annotations

import sys as _sys
from ml.training.legacy import train_lgbm_rank as _impl

_sys.modules[__name__] = _impl
