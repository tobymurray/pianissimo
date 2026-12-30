#!/usr/bin/env bash
# Copy the Pi's recordings tree into the desktop archive, then render new
# takes using FluidSynth and the Salamander Grand Piano SoundFont.
# Files already in the archive are kept even if they disappear from the Pi.
# Takes in .trash are copied for recovery and skipped when rendering.
set -euo pipefail

PI_HOST="${PI_HOST:-piano-pi}"
REMOTE_DIR="${REMOTE_DIR:-recordings}"   # relative to the Pi user's home
LIB="${PIANISSIMO_LIB:-/mnt/data/pianissimo}"
SF2="${PIANISSIMO_SOUNDFONT:-$HOME/.local/share/soundfonts/SalamanderGrandPiano-V3.sf2}"
GAIN="${PIANISSIMO_RENDER_GAIN:-1.0}"
SR="${PIANISSIMO_RENDER_SR:-48000}"
TARGET_PEAK="${PIANISSIMO_TARGET_PEAK_DB:--1.0}"   # peak-normalize each render to this dBFS
MP3_BITRATE="${PIANISSIMO_MP3_BITRATE:-320k}"      # shareable MP3 bitrate ("" disables MP3)

if [ -z "${PIANISSIMO_LIB:-}" ] && ! mountpoint -q /mnt/data; then
  echo "Data drive is not mounted at /mnt/data" >&2
  exit 1
fi
mkdir -p "$LIB"

echo "==> Copying recordings from $PI_HOST to $LIB"
rsync -a --ignore-existing --exclude='.pianissimo-*.tmp' "$PI_HOST:${REMOTE_DIR%/}/" "$LIB/"

if [ ! -f "$SF2" ]; then
  echo "Recordings copied to $LIB. Skipping audio rendering because the SoundFont is missing at $SF2." >&2
  exit 0
fi

encode_audio() {
  local output="$1" temporary
  shift
  temporary="$(mktemp --suffix=".${output##*.}" "$LIB/.render.XXXXXX")" || return 1
  # Publish a completed render without replacing an existing archive file.
  if ffmpeg -y -loglevel error "$@" "$temporary" && ln -T -- "$temporary" "$output"; then
    rm -f -- "$temporary"
    return 0
  fi
  rm -f -- "$temporary"
  return 1
}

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
    if encode_audio "$flac" -i "$wav" "${filt[@]}"; then
      rendered=$((rendered + 1))
    else
      echo "    !! encode failed: $mid" >&2
    fi
    rm -f "$wav"
  fi

  # 2. Shareable MP3, derived from the (already normalized) FLAC.
  if [ -n "$MP3_BITRATE" ] && [ -f "$flac" ] && [ ! -f "$mp3" ]; then
    if encode_audio "$mp3" -i "$flac" -c:a libmp3lame -b:a "$MP3_BITRATE" \
         -metadata title="Piano $(basename "${mid%.mid}")" -metadata artist="FP-10"; then
      encoded=$((encoded + 1))
    else
      echo "    !! mp3 encode failed: $mid" >&2
    fi
  fi
done
echo "    rendered $rendered new FLAC, $encoded new MP3"

echo "Done. Library at $LIB"
