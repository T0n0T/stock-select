"""Compatibility alias for ``ml.model_ops.parity``."""
from __future__ import annotations

import sys as _sys
from ml.model_ops import parity as _impl

_sys.modules[__name__] = _impl
