"""Compatibility alias for ``ml.core.security_identity``."""
from __future__ import annotations

import sys as _sys
from ml.core import security_identity as _impl

_sys.modules[__name__] = _impl
