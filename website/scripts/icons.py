import os,sys
W=sys.argv[1]; pub=W+"/website/public"
BG="#0b1f17"; LIME="#a3e635"; PALE="#ecfccb"
def w(p,s): open(p,"w").write(s.strip()+"\n")
mark='''
  <rect x="150" y="62" width="212" height="388" rx="36" fill="none" stroke="{lime}" stroke-width="18"/>
  <circle cx="256" cy="104" r="9" fill="{lime}"/>
  <g stroke="{lime}" stroke-width="12" stroke-linecap="round" fill="none">
    <path d="M214 176 V330"/><path d="M214 228 H262"/><path d="M214 330 H262"/>
  </g>
  <circle cx="214" cy="170" r="20" fill="{lime}"/>
  <rect x="262" y="210" width="64" height="36" rx="12" fill="{pale}"/>
  <rect x="262" y="312" width="64" height="36" rx="12" fill="{pale}"/>
  <path d="M318 318 L318 428 L346 400 L368 448 L392 436 L370 390 L410 388 Z" fill="#ffffff" stroke="{bg}" stroke-width="12" stroke-linejoin="round"/>
'''.format(lime=LIME,pale=PALE,bg=BG)
logo=f'''<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512" width="512" height="512" role="img" aria-label="android-control logo">
  <title>android-control</title>
  <!-- app-icon tile -->
  <rect width="512" height="512" rx="116" fill="{BG}"/>
  <!-- phone outline with a punch-hole camera, an element tree on its screen, and a pointer tapping a node -->{mark}</svg>'''
w(pub+"/logo.svg",logo)
# maskable / square variants (no rounded corners, mark scaled into the safe zone)
w(pub+"/logo-maskable.svg",f'''<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512" width="512" height="512">
  <rect width="512" height="512" fill="{BG}"/>
  <g transform="translate(256 256) scale(.78) translate(-256 -256)">{mark}</g>
</svg>''')
# favicon: simplified for 16-32 px (thicker strokes, one node, bigger pointer)
fav=f'''<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64" width="64" height="64">
  <title>android-control</title>
  <rect width="64" height="64" rx="14" fill="{BG}"/>
  <rect x="18" y="7" width="28" height="50" rx="6" fill="none" stroke="{LIME}" stroke-width="5"/>
  <circle cx="27" cy="22" r="4" fill="{LIME}"/>
  <path d="M27 24 V37 H33" fill="none" stroke="{LIME}" stroke-width="3.5" stroke-linecap="round" stroke-linejoin="round"/>
  <path d="M35 33 L35 58 L41.500 51.500 L46.500 62 L53 59 L48 48.500 L57 48 Z" fill="#ffffff" stroke="{BG}" stroke-width="3" stroke-linejoin="round"/>
</svg>'''
w(pub+"/favicon.svg",fav)
# feature icons: a small dark tile with a lime glyph, readable on light and dark cards
def icon(name,title,glyph):
    w(f"{pub}/icons/{name}.svg",f'''<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64" width="64" height="64" role="img" aria-label="{title}">
  <title>{title}</title>
  <rect width="64" height="64" rx="14" fill="{BG}"/>
  <g fill="none" stroke="{LIME}" stroke-width="4" stroke-linecap="round" stroke-linejoin="round">{glyph}
  </g>
</svg>''')
P=f'fill="{PALE}" stroke="none"'; L=f'fill="{LIME}" stroke="none"'
icon("tools","Tools for agents",f'''
    <rect x="13" y="15" width="24" height="9" rx="4.500" {P}/>
    <rect x="13" y="28" width="30" height="9" rx="4.500" {L}/>
    <rect x="13" y="41" width="18" height="9" rx="4.500" {P}/>
    <path d="M38 34 L38 54 L43.500 48.500 L47.500 57 L52.500 54.500 L48.500 46 L56 45.500 Z" fill="#ffffff" stroke="{BG}" stroke-width="3"/>''')
icon("nothing-installed","Nothing installed on the phone",f'''
    <rect x="20" y="10" width="24" height="44" rx="6"/>
    <circle cx="32" cy="18" r="1.800" {L}/>
    <path d="M26 33 l5 5 l8 -10" stroke="{PALE}"/>''')
icon("plain-adb","Works over plain adb",f'''
    <rect x="10" y="14" width="44" height="36" rx="7"/>
    <path d="M19 26 l7 6 l-7 6" stroke="{PALE}"/>
    <path d="M31 39 h12" stroke="{PALE}"/>''')
icon("daemon","Keeps itself running",f'''
    <path d="M47 27 A16 16 0 0 0 18 24"/>
    <path d="M17 37 A16 16 0 0 0 46 40"/>
    <path d="M18 14 v10 h10" />
    <path d="M46 50 v-10 h-10"/>
    <circle cx="32" cy="32" r="3.500" {P}/>''')
icon("in-charge","A person stays in charge",f'''
    <path d="M32 9 l18 6 v15 c0 12 -8 20 -18 25 c-10 -5 -18 -13 -18 -25 v-15 z"/>
    <path d="M27 24 v16 M37 24 v16" stroke="{PALE}" stroke-width="5"/>''')
icon("viewer","Optional control page",f'''
    <rect x="9" y="13" width="46" height="31" rx="6"/>
    <path d="M24 53 h16 M32 44 v9"/>
    <path d="M28 22 v13 l11 -6.500 z" fill="{PALE}" stroke="{PALE}" stroke-width="2"/>''')
icon("notify","Tells you when it needs you",f'''
    <path d="M18 43 c3 -3 4 -7 4 -13 c0 -7 4 -12 10 -12 s10 5 10 12 c0 6 1 10 4 13 z"/>
    <path d="M28 49 a4.500 4.500 0 0 0 8 0" stroke="{PALE}"/>
    <path d="M32 18 v-5" />
    <circle cx="47" cy="19" r="5" fill="#ffffff" stroke="{BG}" stroke-width="2.500"/>''')
icon("binary","One binary",f'''
    <path d="M32 9 l20 11 v24 l-20 11 l-20 -11 v-24 z"/>
    <path d="M12 20 l20 11 l20 -11 M32 31 v24" stroke="{PALE}"/>''')
# social card 1200x630
w(pub+"/og.svg",f'''<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1200 630" width="1200" height="630">
  <defs><radialGradient id="g" cx="78%" cy="50%" r="55%"><stop offset="0" stop-color="#1c4a2a"/><stop offset="1" stop-color="{BG}"/></radialGradient></defs>
  <rect width="1200" height="630" fill="url(#g)"/>
  <g transform="translate(780 115) scale(.78)"><rect width="512" height="512" rx="116" fill="#07140f" stroke="{LIME}" stroke-opacity=".35" stroke-width="3"/>{mark}</g>
  <g font-family="-apple-system, 'Segoe UI', Inter, Helvetica, Arial, sans-serif">
    <text x="80" y="230" font-size="76" font-weight="800" fill="{LIME}">android-control</text>
    <text x="80" y="318" font-size="50" font-weight="700" fill="#ffffff">Let AI agents use a real</text>
    <text x="80" y="382" font-size="50" font-weight="700" fill="#ffffff">Android phone</text>
    <text x="80" y="462" font-size="28" fill="{PALE}" fill-opacity=".85">USB · adb · uiautomator · scrcpy-server</text>
    <text x="80" y="504" font-size="28" fill="{PALE}" fill-opacity=".85">19 MCP tools · one Rust binary</text>
  </g>
</svg>''')
# README banner (self-contained, readable on GitHub light and dark)
w(W+"/docs/images/banner.svg",f'''<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1280 320" width="1280" height="320" role="img" aria-label="android-control: let AI agents use a real Android phone">
  <title>android-control: let AI agents use a real Android phone</title>
  <defs><radialGradient id="g" cx="14%" cy="50%" r="60%"><stop offset="0" stop-color="#1c4a2a"/><stop offset="1" stop-color="{BG}"/></radialGradient></defs>
  <rect width="1280" height="320" rx="28" fill="url(#g)"/>
  <g transform="translate(70 50) scale(.43)"><rect width="512" height="512" rx="116" fill="#07140f" stroke="{LIME}" stroke-opacity=".35" stroke-width="4"/>{mark}</g>
  <g font-family="-apple-system, 'Segoe UI', Inter, Helvetica, Arial, sans-serif">
    <text x="340" y="140" font-size="68" font-weight="800" fill="{LIME}">android-control</text>
    <text x="340" y="198" font-size="34" font-weight="600" fill="#ffffff">Let AI agents use a real Android phone</text>
    <text x="340" y="246" font-size="22" fill="{PALE}" fill-opacity=".85">USB · adb · uiautomator · scrcpy-server · 19 MCP tools · one Rust binary</text>
  </g>
</svg>''')
w(pub+"/site.webmanifest",'''{
  "name": "android-control",
  "short_name": "android-control",
  "description": "Let AI agents use a real Android phone over USB, as MCP tools",
  "start_url": "/android-control/",
  "scope": "/android-control/",
  "display": "minimal-ui",
  "background_color": "#0b1f17",
  "theme_color": "#0b1f17",
  "icons": [
    { "src": "/android-control/icon-192.png", "sizes": "192x192", "type": "image/png" },
    { "src": "/android-control/icon-512.png", "sizes": "512x512", "type": "image/png" },
    { "src": "/android-control/icon-maskable-512.png", "sizes": "512x512", "type": "image/png", "purpose": "maskable" }
  ]
}''')
