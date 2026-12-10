"""Visual and structural layout linter for Markdown, SVG diagrams, HTML pages, and figures."""

from render_layout_lint.models import AuditConfig, AuditReport, Finding, Severity

__all__ = ["AuditConfig", "AuditReport", "Finding", "Severity", "__version__"]
__version__ = "0.1.0"
