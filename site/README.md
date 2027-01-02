# Landing page

Plain HTML, CSS and one script: no build step and no requests to other hosts.

```sh
python3 -m http.server 8000 -d site    # then open http://localhost:8000
```

- **Screenshots** are `assets/{review,changes,merge,history}.webp` (1440 x 900 at 2x, dark) and the crops
  `overview` (2x), `checks`, `finish` and `switcher` (3x). Replace a file under the same name to update the page. The loupe in the
  hero points at positions in `review.webp`, given in the app's points by `data-x`/`data-l` and `data-y` on the
  `.spots` buttons.
- **Logo**: the inline SVG in the header and the footer, `assets/icon.svg` (favicon), `assets/og.png`.
- **Address**: `https://loupe.extypen.me`, written in the canonical link, `og:url` and `og:image`.
- **Deploy**: this folder is the whole site, with no build command. On Cloudflare Pages the output directory is `site`.
- **Numbers** come from `docs/PERFORMANCE.md`. Update the page when they change.

The provider marks come from Simple Icons (CC0).

Fonts: Onest and JetBrains Mono, both under the SIL Open Font License (`assets/fonts/OFL-*.txt`).
