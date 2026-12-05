"""Compatibility alias for ``ml.training.target_utils``."""
from __future__ import annotations

import sys as _sys
from ml.training import target_utils as _impl

_sys.modules[__name__] = _impl
