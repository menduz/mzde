# mzde

mzde is a NixOS desktop with [river](https://codeberg.org/river/river),
[kwm](https://github.com/menduz/kwm), the
[win-classic theme](https://github.com/menduz/win-classic-theme), and
[waylock](https://github.com/menduz/waylock).

![mzde with the dark scheme](screenshots/dark.png)
![mzde with the light scheme](screenshots/light.png)

- Hold Super for two seconds to show the key bindings.
- Use Super+Shift O to change between the light and dark themes.
- Use Super+Alt 1 for a screenshot, or Super+Alt 4 to select an area.
- Use Super+Ctrl+Alt F12 to restart kwm when it hangs: river handles these keys itself.
- swayidle locks the screen, switches off the displays, and suspends the system.
- The bar shows tags, system activity, notifications, and the system tray.
- kwm shows the notifications in the colors of the theme. A notification of a sandbox shows the name of the sandbox.
- Sandboxes have separate home directories, network settings, and colors. kwm shows the sandbox name on each window.

## Use

Import the mzde and Home Manager NixOS modules in your system configuration:

```nix
{
  inputs.mzde = {
    url = "git+https://github.com/menduz/mzde.git?ref=main";
    inputs.nixpkgs.follows = "nixpkgs";
    inputs.home-manager.follows = "home-manager";
  };

  outputs = { nixpkgs, home-manager, mzde, ... }: {
    nixosConfigurations.box = nixpkgs.lib.nixosSystem {
      system = "x86_64-linux";
      modules = [
        home-manager.nixosModules.home-manager
        mzde.nixosModules.default
        {
          mzde.enable = true;
          mzde.keymap.layout = "us";
        }
      ];
    };
  };
}
```

Select the `river` session in the display manager.
Use `mzde.sessionTarget` (`river-session.target`) for session services.

## Notifications

kwm is the notification server: refer to `doc/dunst.md` in kwm.
A notification has the colors of the title bar of the theme, or the colors that the program gives.
A notification of a sandbox shows the name of the sandbox at its top right corner.
kwm finds the sandbox from the program, not from the text of the notification.
The actions of a notification are buttons at its bottom right, as in a dialog.
The clock of the bar keeps the history of the notifications in its tooltip.

![Three notifications at the top right: a critical one with the buttons Suspend and Power settings, one of the host, and a build of the code sandbox with a progress bar](screenshots/notifications.png)

## Sandboxes

Add this example to a NixOS module:

```nix
{ pkgs, ... }:
{
  programs.sandboxes = {
    enable = true;
    environments.work = {
      description = "Development";
      backend = "bwrap";
      winTheme.preset = "teal";
      paths = [ "~/code" ];
      git = "read";
      lanAccess = false;
      commands.make = pkgs.gnumake;
    };
  };

  mzde.sandboxes.homeManagerUser = "alice";
}
```

Replace `alice` with your Home Manager user name.
Create `~/code` before you start the sandbox.

The `work` sandbox keeps its home directory between runs.
It can write to the host directory `~/code` and read the host Git configuration.
It has internet access, but no access to local networks.
The `make` command runs only in sandboxes that define it.
On the host, this command stops with an error.

The `work` sandbox follows the light or dark scheme of the host, also while it runs.
Its dark scheme is the `teal-dark` preset with the title bar color of `teal`
(a sandbox gets `<preset>-dark` if win-classic-theme has it, else `dark`).
To keep one scheme, set `followColorScheme = false`.

Press Super+Space to open the rofi sandbox menu.
Select a sandbox, or select `host` to run the program on the host.
rofi then shows the program menu.
Select a program to start it in the selected sandbox.
The program menu uses the theme of that sandbox.
Use Super+Return to select a sandbox and open its terminal.
These menus also include the host.
A custom binding for these keys replaces the menu.

![A terminal in the teal code sandbox floats above two host terminals](screenshots/sandbox.png)

```sh
sandbox list
sandbox run work
sandbox run work -- make -C ~/code/project
sandbox current
sandbox ps
sandbox stop work
```

`mzde.sandboxes.homeManagerUser` gives each sandbox selected Home Manager files with read-only access.
Each sandbox gets its own GTK theme and Ghostty colors.

The `bwrap` backend uses the host kernel.
For gVisor, set `backend = "gvisor";` and `gui = false;`.
The terminal menu then opens Ghostty on the host with a shell in the sandbox.
GUI sandboxes share the host Wayland socket, which permits access to compositor functions such as screen capture.

### OpenSnitch

mzde includes a fork of OpenSnitch ([menduz/opensnitch](https://github.com/menduz/opensnitch), branch `fork`).
To use it in place of the nixpkgs version, add this overlay:

```nix
nixpkgs.overlays = [ mzde.overlays.opensnitch ];
```

The fork changes these sandbox behaviors:

- The daemon reads the sandbox of each process from its cgroup (`sandbox-<name>.slice`). A process cannot change its cgroup, but it can change `SANDBOX_NAME`.
- The prompt shows the sandbox name in the sandbox color. A rule that you make from the prompt applies only to that sandbox.
- Rules can match the `process.sandbox` operand.
- With `opensnitch.enable = true;` in its settings, a sandbox runs its own daemon in its network namespace. The UI shows this daemon as the node `unix:/<name>`. The nixpkgs daemon cannot open its netfilter queue in a user namespace.

Refer to [the sandbox instructions](sandboxes/README.md) for access controls, commands, network settings, and backend limits.
For use without the desktop, import `mzde.nixosModules.sandboxes`.

## Options

Refer to [nix/options.nix](nix/options.nix) for the desktop options.

- `mzde.bindings`, `mzde.floatRules`, `mzde.startupCommands`: key bindings, floating windows, and startup commands. A float rule with `sticky = true` shows the window on all tags; mzde adds such rules for the prompts of OpenSnitch and pinentry-gnome3.
- `mzde.terminal`, `mzde.keymap`, `mzde.keyRepeat`, `mzde.naturalScroll`: terminal and input settings.
- `mzde.bar.right`, `mzde.bar.end`: bar widgets.
- `mzde.colors`, `mzde.kwm.settings`: colors and window manager settings.
- `mzde.lock.*`: idle timers and the command after unlock.
- `mzde.rofi.*`: menu settings.
- `programs.win-classic-theme.*`: desktop theme.
- `programs.sandboxes.*`: sandbox settings in [sandboxes/module.nix](sandboxes/module.nix).
- `mzde.sandboxes.*`: desktop integration in [nix/sandboxes.nix](nix/sandboxes.nix).

## Development

To use a local input, add `--override-input kwm git+file:///path/kwm` to the Nix command.
From a parent flake, use `--override-input mzde/kwm git+file:///path/kwm`.

Run the applicable check:

```sh
nix build .#checks.x86_64-linux.sandboxes
nix build .#checks.x86_64-linux.lock-prompt
nix build .#checks.x86_64-linux.kwim-apply
```

The checks test sandbox operation, lock prompt position, and input settings after a delayed river response.

Run `nix run .#screenshots` to update the desktop screenshots.
Run `nix build .#screenshots` to build the screenshots.
The build also creates `sandbox.png`: two host terminals and a floating terminal in the `code` sandbox, with the dark desktop theme and the teal sandbox theme.
All screenshots use fixed clock, CPU, memory, disk, and tray values.
The demo system in `dev/demo.nix` copies the theme, bar, and sandbox settings of nix-config.
A mock cgroup puts the sandbox terminal in the `code` sandbox for kwm.
