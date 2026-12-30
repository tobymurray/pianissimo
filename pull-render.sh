#!/usr/bin/env bash
# Pull new recordings from the Pi (this is also the off-Pi backup) and render
# any take that doesn't yet have audio, using FluidSynth + the Salamander Grand
# Piano SoundFont. Runs on this PC, on demand.
#
#   - .mid files are mirrored from the Pi into $LIB (deletes propagate)
#   - each take gets a sibling .flac (archive) and .mp3 (shareable, e.g. Signal)
#   - audio for takes deleted on the Pi is pruned
#
# Override any of these via the environment.
set -euo pipefail

PI_HOST="${PI_HOST:-piano-pi}"
REMOTE_DIR="${REMOTE_DIR:-recordings/}"   # relative to the Pi user's home
LIB="${PIANISSIMO_LIB:-$HOME/Music/pianissimo}"
SF2="${PIANISSIMO_SOUNDFONT:-$HOME/.local/share/soundfonts/SalamanderGrandPiano-V3.sf2}"
GAIN="${PIANISSIMO_RENDER_GAIN:-1.0}"
SR="${PIANISSIMO_RENDER_SR:-48000}"
TARGET_PEAK="${PIANISSIMO_TARGET_PEAK_DB:--1.0}"   # peak-normalize each render to this dBFS
MP3_BITRATE="${PIANISSIMO_MP3_BITRATE:-320k}"      # shareable MP3 bitrate ("" disables MP3)

[ -f "$SF2" ] || { echo "SoundFont not found: $SF2" >&2; exit 1; }
mkdir -p "$LIB"

echo "==> Syncing recordings from $PI_HOST  ->  $LIB   (backup)"
# Mirror .mid takes and .json practice sidecars, preserving the YYYY/MM-DD tree. --delete removes local takes
# that were deleted on the Pi; local .flac are excluded so they're protected
# from --delete (orphans are pruned below). The Pi's .trash is skipped.
rsync -a --delete --prune-empty-dirs --exclude='.pianissimo-*.tmp' \
  -f '- .trash/' \
  -f '+ */' \
  -f '+ *.mid' \
  -f '+ *.json' \
  -f '- *' \
  "$PI_HOST:$REMOTE_DIR" "$LIB/"

echo "==> Rendering takes that lack audio"
shopt -s globstar nullglob
rendered=0
encoded=0
for mid in "$LIB"/**/*.mid; do
  flac="${mid%.mid}.flac"
  mp3="${mid%.mid}.mp3"

  # 1. Archive FLAC (rendered once).
  if [ ! -f "$flac" ]; then
    echo "    render: ${mid#"$LIB"/}"
    wav="$(mktemp --suffix=.wav)"
    # Render to 32-bit float (no clipping, full headroom).
    if ! fluidsynth -ni -g "$GAIN" -r "$SR" -o audio.file.format=float \
          -F "$wav" "$SF2" "$mid" >/dev/null 2>&1; then
      echo "    !! synth failed: $mid" >&2; rm -f "$wav"; continue
    fi
    # Peak-normalize to TARGET_PEAK dBFS so soft takes are still audible. This
    # is a single gain change -- the performance's own dynamics are untouched.
    max="$(ffmpeg -hide_banner -i "$wav" -af volumedetect -f null /dev/null 2>&1 \
           | sed -n 's/.*max_volume: \(-*[0-9.]*\) dB.*/\1/p')"
    filt=()
    if [ -n "$max" ]; then
      boost="$(awk -v m="$max" -v t="$TARGET_PEAK" 'BEGIN{printf "%.2f", t - m}')"
      filt=(-af "volume=${boost}dB")
    fi
    if ffmpeg -y -loglevel error -i "$wav" "${filt[@]}" "$flac"; then
      rendered=$((rendered + 1))
    else
      echo "    !! encode failed: $mid" >&2; rm -f "$flac"
    fi
    rm -f "$wav"
  fi

  # 2. Shareable MP3, derived from the (already normalized) FLAC.
  if [ -n "$MP3_BITRATE" ] && [ -f "$flac" ] && [ ! -f "$mp3" ]; then
    if ffmpeg -y -loglevel error -i "$flac" -c:a libmp3lame -b:a "$MP3_BITRATE" \
         -metadata title="Piano $(basename "${mid%.mid}")" -metadata artist="FP-10" \
         "$mp3"; then
      encoded=$((encoded + 1))
    else
      echo "    !! mp3 encode failed: $mid" >&2; rm -f "$mp3"
    fi
  fi
done
echo "    rendered $rendered new FLAC, $encoded new MP3"

echo "==> Pruning audio for takes deleted on the Pi"
pruned=0
for audio in "$LIB"/**/*.flac "$LIB"/**/*.mp3; do
  mid="${audio%.*}.mid"
  if [ ! -f "$mid" ]; then
    echo "    remove orphan: ${audio#"$LIB"/}"
    rm -f "$audio"
    pruned=$((pruned + 1))
  fi
done
echo "    pruned $pruned orphan(s)"

echo "Done. Library at $LIB"
