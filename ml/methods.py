"""Compatibility alias for ``ml.core.methods``."""
from __future__ import annotations

import sys as _sys
from ml.core import methods as _impl

_sys.modules[__name__] = _impl
