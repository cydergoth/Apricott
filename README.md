# Apricott

Patch your apps, mics and outputs together on a canvas.

![Apricott rack](https://getapricott.net/img/shots/hero.png)

Apricott is a PipeWire audio router for Linux, heavily inspired by audio patchbays and specifically the 20th Century Food Court minigame in Zachtronics' Last Call BBS. You get a canvas where you can place modules, route audio cables between them, and keep your spaghetti organized with sticky notes and cable clips.

I'm bad at writing docs, so for guides, screenshots and downloads head to [getapricott.net](https://getapricott.net). Thanks for trying it!

## So what's the shtick?

While the Apricott service is running, WirePlumber hands app-stream routing over to it. Apricott creates the links, sets the default sink and source, and manages your virtual devices. You can give each app its own module and route everything exactly how you like. If you just want a simple setup to control audio for a few applications, you can set it and forget it. If you stop the service, WirePlumber just takes routing back.

## Some things you can do

- Split audio across multiple outputs, or amplify a specific route before it hits a mixer.
- Use Hotkey Detectors to put keybinds on A/B switches, control board profiles and mutes.
- Work one switch from a Stream Deck key and a hotkey (or up to four sources) with a Control Merge.
- Run shell commands from Stream Deck keys or hotkeys with a Command module: one per press, or separate commands for on and off.
- Show a script's output on Stream Deck keys and strips with a Script module: it runs on a timer or a press, and plain text or JSON (with level bars and on lights) goes out of its DATA ports.
- Put CPU, memory, temperatures, disk and network rates on Stream Deck keys with a System module (eight outputs, one value per key).
- Do the same for a graphics card with a GPU module: load, temperature, VRAM, power, fan, clocks and encoder load (NVIDIA through the driver, or AMD).
- Build control boards with per-channel sliders, mute buttons, master outputs and profiles.
- Link a Stream Deck + and create custom pages. Assign keys and dials to actions, and show live levels, slider positions or other info from your modules on the touch strip (tap a section to flip between two views) or on the keys themselves.
- Link a 15-key Stream Deck (MK.2 or the original) and create custom pages of 15 keys. Its keys can show module info too: an A/B state, a level bar, a mute light.

Modules so far include hardware and virtual I/O, app sources and sinks, splitters, mixers, amplifiers, A/B Selectors, A/B Switches, Key Gates, Control Boards, Hotkey Detectors, Composite Controllers, Control Merges, Commands, Scripts, System and GPU monitors and Stream Deck + and MK.2 handlers.

## Requirements

- Linux with PipeWire 1.4.2 or newer and WirePlumber 0.5 or newer, running a systemd user session. That's Arch (and Arch-based distros), current Fedora, Debian 13, Ubuntu 25.10 and Ubuntu 26.04. Ubuntu 24.04 and Mint 22 ship an older PipeWire, so they aren't supported yet.
- Global hotkeys currently use KDE Plasma's shortcut system. I do plan on expanding support for those.
- A few runtime bits most desktops already have: `pipewire-alsa`, ALSA, `libxkbcommon-x11` and a Vulkan or OpenGL driver. The installer checks for these.
- A Stream Deck + or 15-key Stream Deck (MK.2) is optional (the installer can add a udev rule for it, which needs sudo).

## Install

Grab the latest release from the [download page](https://getapricott.net/download.php), then:

```sh
tar xf apricott-0.2.2-x86_64-linux.tar.gz
cd apricott-0.2.2-x86_64-linux
./install.sh
```

Then open Apricott from your app menu. Apricott is always free; if you love it, [donations are welcome](https://getapricott.net/download.php). Your racks are saved in `~/.local/share/apricott/profiles`.

To remove it, run `~/.local/opt/apricott/uninstall.sh`. It puts your audio back to normal PipeWire/WirePlumber routing.

The full install guide, including the Stream Deck setup and troubleshooting, is at [getapricott.net/install.php](https://getapricott.net/install.php).

## Building from source

You'll need a Rust toolchain, `pkg-config`, `clang`/`libclang`, a C and C++17 compiler, and the development headers for PipeWire (including libspa), ALSA and udev. On Debian/Ubuntu that's roughly `build-essential clang pkg-config libpipewire-0.3-dev libspa-0.2-dev libasound2-dev libudev-dev`.

```sh
cargo build --release -p apricott-service -p apricott-gui
```

Make sure you name both packages, since a plain `cargo build --release` only builds the GUI.

## What's next?

It's very early and there aren't a ton of modules yet, but the core is there. I've only tested this with a few people so far, so there will be some kinks to work out. That's why 0.1.0 is out in the open.

Future plans include more stylized and themed artwork, third-party modules people can create and share, support for more Stream Decks (XL, Mini, Neo) and external displays, APIs for Linux DAWs and other apps, and an audio playground for synths and custom sounds.

## Found a bug?

Please reach out with any bugs or suggestions. Open an issue here, or email me at jason@jtbsllc.com. I'm not a big GitHub user, so please forgive me while I get the hang of it.

## License

Apricott is free and open source under the [GPL-3.0](LICENSE). The module format and example modules are [MIT](LICENSE-MODULES), so go ahead and make and share your own modules (the modules and artwork that ship with Apricott fall under the main license). Third-party stuff keeps its own licenses (see [THIRD-PARTY-NOTICES](THIRD-PARTY-NOTICES)).
