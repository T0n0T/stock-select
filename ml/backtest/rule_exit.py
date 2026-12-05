"""Compatibility alias for ``ml.policy.rule_exit``."""
from __future__ import annotations

import sys as _sys
from ml.policy import rule_exit as _impl

_sys.modules[__name__] = _impl
