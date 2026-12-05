"""Compatibility alias for ``ml.training.legacy.trial_params``."""
from __future__ import annotations

import sys as _sys
from ml.training.legacy import trial_params as _impl

_sys.modules[__name__] = _impl
