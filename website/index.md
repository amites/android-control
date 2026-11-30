---
layout: home

hero:
  name: android-control
  text: Let AI agents use a real Android phone
  tagline: Plug a phone or tablet into a Linux machine or a Mac over USB and hand it to Claude and other agents as MCP tools. It works through adb, installs nothing on the phone, and is built from source.
  image:
    src: /logo.svg
    alt: android-control
  actions:
    - theme: brand
      text: What is android-control?
      link: /guide/what-is-android-control
    - theme: alt
      text: Getting Started
      link: /guide/getting-started
    - theme: alt
      text: GitHub
      link: https://github.com/amites/android-control

features:
  - icon: { src: /icons/tools.svg, width: 32, height: 32 }
    title: Tools for agents
    details: Screenshots, the element tree, tap by text or resource id, swipe, typing, Back and Home, apps, waiting for text, multi-step batches. 18 MCP tools; actions can return the settled screen
  - icon: { src: /icons/nothing-installed.svg, width: 32, height: 32 }
    title: Nothing installed on the phone
    details: USB debugging and the adb server are all it needs. The optional scrcpy-server is pushed to /data/local/tmp and run from there, and only after you opt in
  - icon: { src: /icons/plain-adb.svg, width: 32, height: 32 }
    title: Works without scrcpy-server
    details: Screenshots, the element tree, taps, swipes, keys, ASCII typing, apps and URLs all go through plain adb shell commands
  - icon: { src: /icons/daemon.svg, width: 32, height: 32 }
    title: Keeps itself running
    details: A long-running daemon owns the phone, notices plugging and unplugging through adb, and runs as a launchd or systemd user service with no browser open
  - icon: { src: /icons/in-charge.svg, width: 32, height: 32 }
    title: A person stays in charge
    details: AI tasks can be paused, taken over or stopped at any time; risky steps wait for your OK, and an agent can't approve its own task
  - icon: { src: /icons/viewer.svg, width: 32, height: 32 }
    title: Optional control page
    details: Watch the phone's own H.264 video in a browser, act on it and hand out tasks. Behind a login token; no port is open unless you start it
  - icon: { src: /icons/notify.svg, width: 32, height: 32 }
    title: Tells you when it needs you
    details: Telegram or Bark notifications when the phone asks to allow USB debugging, goes offline, or auto-unlock gives up
  - icon: { src: /icons/binary.svg, width: 32, height: 32 }
    title: One Rust binary
    details: Daemon, MCP server, command line and control page in one program. Build it with cargo, run android-control and it walks you through setup
---
