#!/usr/bin/env bash
# Record docs/demo.webp: scripted commands on made-up windows over a drawn landscape, on the
# built-in display. Nothing of yours is in the picture, and the keyboard stays where it is.
#   scripts/demo.sh [OUT.webp]
# Needs ffmpeg and webp, and Screen Recording permission for your terminal.
set -euo pipefail
cd "$(dirname "$0")/.."
out=${1:-docs/demo.webp}
work=$(mktemp -d /tmp/tilescape-demo.XXXX)
export TMPDIR=$work TILESCAPE_CONFIG=$PWD/examples/demo/tilescape.toml TILESCAPE_DEMO_CAPTION=$work/caption
trap 'scripts/sandbox.sh stop; rm -rf "$work"' EXIT
t() { scripts/sandbox.sh tilescape "$@"; }
say() { printf '%s' "$1" > "$work/caption"; }
# step KEYS WORDS SECONDS COMMAND...: show the caption, then do it.
step() { say "{b$1{.  $2"; sleep 0.22; local s=$3; shift 3; "$@"; sleep "$s"; }

# Editor and terminal on workspace 1, notes on workspace 2.
: > "$work/caption"
scripts/sandbox.sh start 3 100 demo; sleep 0.8
t move-node-to-workspace 2; sleep 0.8; t focus left; sleep 0.8

# screencapture counts the main display first.
n=1; [ "$(t list-monitors --format '%{monitor-is-main}')" = true ] || n=2
screencapture -x -v -V 16 -D "${DISPLAY_NUMBER:-$n}" "$work/raw.mov" & movie=$!
sleep 1.4
step 'open'  'A new window finds its place'   0.9 scripts/sandbox.sh more
step 'open'  'And another'                    0.9 scripts/sandbox.sh more
step '⌥⇧H'   'Past the edge: the rest stack up' 0.8 t move left
step '⌥⇧L'   'Change your mind midway'        0   t move right
sleep 0.1; t move left; sleep 1
step '⌥='    'Resize'                         0.14 t resize smart +110
t resize smart +110; sleep 0.7
step '⌥/'    'Columns become rows'            0.9 t layout tiles horizontal vertical
step '⌥/'    'And columns again'              0.9 t layout tiles horizontal vertical
step '⌥2'    'Slide to another workspace'     0.9 t workspace 2
step '⌥1'    'And back'                       0.9 t workspace 1
step '⌥-'    'Resize'                         0.14 t resize smart -110
t resize smart -110; sleep 0.7
step 'close' 'The others fill the gap'        0.7 scripts/sandbox.sh fewer
scripts/sandbox.sh fewer; sleep 0.9
say ''
wait "$movie"
[ -z "${RAW:-}" ] || cp "$work/raw.mov" "$RAW"

# Without the menu bar's strip, starting just before the first step. The recording has a frame only
# when something moved, so every picture gets the time until the next one.
top=76 from=1
ffmpeg -v error -ss $from -copyts -i "$work/raw.mov" -fps_mode passthrough -enc_time_base 1:1000 \
  -vf "crop=iw:ih-$top:0:$top,scale=${WIDTH:-1080}:-2:flags=lanczos" -frame_pts 1 "$work/%06d.png"
args=() last=
for f in "$work"/*.png; do
  now=$((10#$(basename "$f" .png)))
  [ -z "$last" ] || [ $((now - last)) -ge 12 ] || continue # Browsers slow down anything shorter.
  [ -z "$last" ] || args+=(-d $((now - last)) "$file")
  last=$now file=$f
done
img2webp -loop 0 -min_size -lossy -q "${QUALITY:-40}" -m 4 "${args[@]}" -d 1200 "$file" -o "$out"
ls -lh "$out" | awk "{print \$5}"
