"""Compatibility alias for ``ml.policy.exit_indicators``."""
from __future__ import annotations

import sys as _sys
from ml.policy import exit_indicators as _impl

_sys.modules[__name__] = _impl
