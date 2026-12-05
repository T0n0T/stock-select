"""Compatibility alias for ``ml.core.parallelism``."""
from __future__ import annotations

import sys as _sys
from ml.core import parallelism as _impl

_sys.modules[__name__] = _impl
