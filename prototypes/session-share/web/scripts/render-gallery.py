"""Render exported DOM from the actual built React viewer to review stills.

Requires WeasyPrint 70 + Poppler. This does not run a browser or verify
native layout, scroll, selection, animation, or frame timing.
"""
from __future__ import annotations

import argparse
import re
import subprocess
import tempfile
from pathlib import Path

from weasyprint import CSS, HTML
from weasyprint.text.fonts import FontConfiguration
from weasyprint.urls import URLFetcher
from PIL import Image


def render(dom_dir: Path, dist: Path, output: Path, width: int) -> None:
    assets = dist.resolve() / 'assets'
    fetcher = URLFetcher(allowed_protocols=('file', 'data'), fail_on_errors=True)
    font_conf = FontConfiguration()
    # Keep the app's authored/cascaded style. Only give this non-browser
    # engine an auto-height printable page instead of scrollable viewport.
    for html_path in sorted(dom_dir.glob('*.html')):
        raw_html = html_path.read_text()
        raw_html = re.sub(r'<script\b[^>]*>.*?</script\s*>', '', raw_html, flags=re.I | re.S)
        raw_html = re.sub(r'<link\b[^>]*rel=["\x27]stylesheet["\x27][^>]*>', '', raw_html, flags=re.I)
        overrides = f'''
          @page {{ size: {width}px 1500px; margin: 0; background: #1b1a19; }}
          html, body {{ width: {width}px; margin: 0; padding: 0; }}
          .gallery-export .shell, .gallery-export .viewer, .gallery-export .activity {{
            display:block; height:auto; min-height:0; flex:none; width:{width}px;
          }}
          .gallery-export .feed-scroll {{ display:block; width:{width}px; overflow:visible; }}
          .gallery-export .transcript, .gallery-export .follow-rail {{
            display:block; width:{min(width-36,670)}px; max-width:{min(width-36,670)}px;
            margin-left:auto; margin-right:auto;
          }}
          .gallery-export .follow-rail {{ display:flex; margin-top:8px; }}
          .gallery-export .copy-excerpt-button, .gallery-export .jump {{
            display:inline-flex; align-items:center; white-space:nowrap;
          }}
          .gallery-export .copy-excerpt-button {{ min-width:52px; }}
          .gallery-export .copy-excerpt-button svg, .gallery-export .jump svg {{ margin-right:4px; }}
          .gallery-export svg path {{ stroke:#a6a299; }}
          .gallery-export .fixture-toolbar, .gallery-export .gallery-controls {{ display:none !important; }}
          .gallery-export details:not([open]) > :not(summary) {{ display:none !important; }}
          .gallery-export .session-status > span + span {{ margin-left:12px; }}
          .gallery-export summary > svg, .gallery-export .turn-divider svg {{ margin-right:6px; }}
          .gallery-export .tool-batch summary span + span {{ margin-left:8px; }}
          .gallery-export .command summary code {{ margin-left:8px; white-space:normal; }}
          .gallery-export button {{ display:inline-block; width:auto; min-width:0; }}
          .gallery-export .code-pane pre {{ white-space:pre-wrap; width:100%; }}
          .gallery-export .code-pane pre span {{ width:100%; }}
        '''
        # CSS is author style in the original DOM. Keep that cascade order
        # by appending the narrow print adapter at the end of that sheet.
        html = HTML(
            string=raw_html.replace('</head>', f'<style>{overrides}</style></head>', 1),
            base_url=assets.as_uri() + '/',
            media_type='screen',
            url_fetcher=fetcher,
        )
        doc = html.render(font_config=font_conf)
        if len(doc.pages) != 1:
            raise ValueError(f'{html_path.name}: expected exactly one render page, got {len(doc.pages)}')
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp)
            pdf = path / 'page.pdf'
            doc.write_pdf(pdf)
            subprocess.run(['pdftoppm', '-r', '96', '-f', '1', '-l', '1', '-singlefile', '-png', str(pdf), str(path / 'page')], check=True)
            with Image.open(path / 'page.png') as raster:
                img = raster.convert('RGB')
                # Trim unused print blank below the fixture, leave 48 px of
                # its native surface. Never alter the rendered content.
                bg = img.getpixel((width - 1, 1450))
                from PIL import ImageChops
                diff = ImageChops.difference(img, Image.new('RGB', img.size, bg))
                bounds = diff.getbbox()
                if not bounds:
                    raise ValueError(f'{html_path.name}: blank visual export')
                bottom = min(1450, max(350, bounds[3] + 48))
                img = img.crop((0, 0, width, bottom))
                img.save(output / f'{html_path.stem}.webp', format='WEBP', quality=90, method=6)
                print(f'{html_path.stem}: {img.width}×{img.height}')


if __name__ == '__main__':
    app = argparse.ArgumentParser()
    app.add_argument('dom_dir', type=Path)
    app.add_argument('dist', type=Path)
    app.add_argument('output', type=Path)
    app.add_argument('--width', type=int, default=960)
    args = app.parse_args()
    args.output.mkdir(parents=True, exist_ok=True)
    render(args.dom_dir, args.dist, args.output, args.width)
