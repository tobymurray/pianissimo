"""Keep Trunk's module bootstrap compatible with a script-src 'self' policy."""
import hashlib
import os
from pathlib import Path
import re

staging = Path(os.environ["TRUNK_STAGING_DIR"])
index = staging / "index.html"
html = index.read_text()
pattern = r'<script\b(?=[^>]*\btype=["\']module["\'])(?![^>]*\bsrc=)[^>]*>(.*?)</script>'

def externalize(match):
    script = match[1].strip().encode()
    name = f"bootstrap-{hashlib.sha256(script).hexdigest()[:16]}.js"
    (staging / name).write_bytes(script)
    # Keep the module's original position relative to the deferred renderer.
    return f'<script type="module" src="/{name}"></script>'

html, count = re.subn(pattern, externalize, html, flags=re.DOTALL)
if count != 1:
    raise SystemExit(f"Expected one Trunk module bootstrap, found {count}")
index.write_text(html)
