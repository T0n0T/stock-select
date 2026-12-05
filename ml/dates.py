"""Compatibility alias for ``ml.core.dates``."""
from __future__ import annotations

import sys as _sys
from ml.core import dates as _impl

_sys.modules[__name__] = _impl
