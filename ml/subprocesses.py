"""Compatibility alias for ``ml.core.subprocesses``."""
from __future__ import annotations

import sys as _sys
from ml.core import subprocesses as _impl

_sys.modules[__name__] = _impl
