"""Compatibility alias for ``ml.core.db``."""
from __future__ import annotations

import sys as _sys
from ml.core import db as _impl

_sys.modules[__name__] = _impl
