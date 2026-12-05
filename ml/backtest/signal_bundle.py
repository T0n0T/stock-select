"""Compatibility alias for ``ml.policy.signal_bundle``."""
from __future__ import annotations

import sys as _sys
from ml.policy import signal_bundle as _impl

_sys.modules[__name__] = _impl
