# The icons of Olo (https://github.com/benmyles/olo, MIT) as the icon theme
# "SE98", above the real SE98.
#
# The icon theme of each win-classic scheme inherits "SE98" by name. Thus this
# theme takes that name, and the real SE98 gets the name "SE98-Base". The
# recolored action icons, toggle-theme and the sandboxes stay as they are.
#
# A drawing holds the details of all sizes (the classes fromN and uptoN), and
# only a style sheet for one size selects them. GTK, rofi and kwm do not have
# that style sheet, thus the build makes a PNG for each size.
{
  lib,
  runCommand,
  resvg,
  se98,
}:
let
  sizes = [ 16 20 22 24 32 48 64 96 128 256 ];
  # The sizes at which a drawing changes: STEPS in crates/xdg/src/svg.rs.
  steps = [ 16 24 32 48 64 96 128 256 512 ];
  contexts = {
    places = "Places";
    mimetypes = "MimeTypes";
    devices = "Devices";
    apps = "Applications";
    status = "Status";
    actions = "Actions";
  };

  # The same style sheet as svg::sheet of Olo.
  sheet =
    px:
    let
      at = lib.foldl' (a: n: if n <= px then n else a) 16 steps;
      line = (if px > 80 then px / 80.0 else 1.0) * 64 / px;
      hide = c: n: ".${c}${toString n}{display:none !important}";
      width = c: w: ".${c}{stroke-width:${toString w} !important}";
    in
    builtins.toFile "olo-${toString px}.css" (
      lib.concatMapStrings (hide "from") (lib.filter (n: at < n) steps)
      + lib.concatMapStrings (hide "upto") (lib.filter (n: at > n) steps)
      + width "o" (line * 2)
      + width "l" line
      + width "i" (line * 0.6)
    );

  dirs = lib.concatMap (px: map (c: { inherit px c; }) (lib.attrNames contexts)) sizes;
  dirName = d: "${toString d.px}x${toString d.px}/${d.c}";
  index = builtins.toFile "index.theme" (
    ''
      [Icon Theme]
      Name=Olo and SE98
      Inherits=SE98-Base,Chicago95,SE98-Papirus-Symbolic,Adwaita,hicolor
      Directories=${lib.concatMapStringsSep "," dirName dirs}
    ''
    + lib.concatMapStrings (d: ''

      [${dirName d}]
      Size=${toString d.px}
      Context=${contexts.${d.c}}
      Type=Fixed
    '') dirs
  );
in
runCommand "olo-icons"
  {
    nativeBuildInputs = [ resvg ];
    # Chicago95 and Adwaita go into the profile with the theme.
    propagatedUserEnvPkgs = se98.propagatedUserEnvPkgs or [ ];
    meta = {
      description = "The icons of Olo, with SE98 for the other names";
      homepage = "https://github.com/benmyles/olo";
      # The drawings are MIT; the output also links SE98.
      license = [ lib.licenses.mit ] ++ lib.toList (se98.meta.license or [ ]);
      platforms = lib.platforms.linux;
    };
  }
  ''
    icons=$out/share/icons
    mkdir -p "$icons/SE98"
    for theme in ${se98}/share/icons/*; do
      name=$(basename "$theme")
      if [ "$name" = SE98 ]; then name=SE98-Base; fi
      ln -s "$theme" "$icons/$name"
    done
    cp ${index} "$icons/SE98/index.theme"
    install -Dm644 ${./LICENSE} "$out/share/licenses/olo-icons/LICENSE"

    ${lib.concatMapStrings (px: ''
      mkdir -p png/${toString px}
      for svg in ${./svg}/*.svg; do
        resvg --stylesheet ${sheet px} -w ${toString px} -h ${toString px} \
          "$svg" "png/${toString px}/$(basename "$svg" .svg).png"
      done
      while IFS=$'\t' read -r name context drawing; do
        install -Dm644 "png/${toString px}/$drawing.png" \
          "$icons/SE98/${toString px}x${toString px}/$context/$name.png"
      done <${./names.tsv}
    '') sizes}
  ''
