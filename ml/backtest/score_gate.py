"""Compatibility alias for ``ml.policy.score_gate``."""
from __future__ import annotations

import sys as _sys
from ml.policy import score_gate as _impl

_sys.modules[__name__] = _impl
