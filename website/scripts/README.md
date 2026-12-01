# Asset generators

The logo, icons and diagrams in `website/public/` and `docs/images/banner.svg` are generated. Run these from the
repository root after changing a script.

```bash
python3 website/scripts/icons.py .            # logo, favicon, feature icons, social card and banner (SVG)
node website/scripts/icons-png.mjs .          # PNG and ICO renditions; needs `npm install sharp` somewhere on NODE_PATH
python3 website/scripts/diagrams.py website/public   # the five diagrams, light and dark
```
