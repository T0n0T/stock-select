"""Compatibility alias for ``ml.core.env``."""
from __future__ import annotations

import sys as _sys
from ml.core import env as _impl

_sys.modules[__name__] = _impl
