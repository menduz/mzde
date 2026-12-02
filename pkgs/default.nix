# The packages of mzde, built with the given nixpkgs from the sources in the
# inputs of flake.nix.
{ pkgs, inputs }:
# The recipes of river, kwm and waylock are in their repositories (nix/), next
# to build.zig.zon and the hash of their Zig dependencies.
let
  # Zig 0.17.1, the official release that kwm pins (nixpkgs has no Zig 0.17.1).
  # river, waylock and kwim build with it too, so the system builds one Zig.
  zig = pkgs.callPackage "${inputs.kwm}/nix/zig.nix" { };
in
{
  river = pkgs.callPackage "${inputs.river}/nix" {
    riverSource = inputs.river;
    riverZig = zig;
    version = "0.6.0-dev-${inputs.river.shortRev or "dirty"}";
  };
  kwm = pkgs.callPackage "${inputs.kwm}/nix" {
    kwmSource = inputs.kwm;
    kwmZig = zig;
    version = "0-unstable-${inputs.kwm.lastModifiedDate or "0"}";
    # The configuration of mzde has a desktop color below the windows.
    withBackground = true;
  };
  kwim = pkgs.callPackage ./kwim.nix {
    src = inputs.kwim;
    kwimZig = zig;
  };
  waylock = pkgs.callPackage "${inputs.waylock}/nix" {
    waylockSource = inputs.waylock;
    waylockZig = zig;
    version = "0-unstable-${inputs.waylock.lastModifiedDate or "0"}";
  };

  # rofi with a patch: the list of a fullscreen window gets a new height when
  # the number of entries changes. The modal menus need this.
  rofi-unwrapped = pkgs.rofi-unwrapped.overrideAttrs (old: {
    patches = (old.patches or [ ]) ++ [ ./rofi-relayout-list.patch ];
  });

  # swayidle with a patch: when a logind idle inhibitor stops the timeouts, the
  # pending resume commands run. Without it, an inhibitor that starts while the
  # outputs are off (a notification sound) drops `wlopm --on`, and the outputs
  # stay off after the user comes back.
  swayidle = pkgs.swayidle.overrideAttrs (old: {
    patches = (old.patches or [ ]) ++ [ ./swayidle-resume-on-inhibit.patch ];
  });
}
