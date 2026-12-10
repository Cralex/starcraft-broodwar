#!/bin/bash
# Runs build/dos/scbw.exe in DOSBox-X on the game directory.
#   dos/run-dosbox.sh                 play
#   FRAMES=500 SHOTS=100:F100.PPM dos/run-dosbox.sh   automated test run (no sound, exits)
set -e
ROOT="$(cd -P "$(dirname "$0")/.." && pwd)"
GAME="${GAME:-$ROOT/game}"
cp "$ROOT/${EXE:-build/dos/scbw.exe}" "$GAME/SCBW.EXE"
cp "$ROOT/toolchain/cwsdpmi/bin/CWSDPMI.EXE" "$GAME/CWSDPMI.EXE"
CONF="$ROOT/build/run.conf"
cp "$ROOT/dos/dosbox-x.conf" "$CONF"
# CONF_SED: a sed expression applied to the copied config (e.g. s/^core=.*/core=normal/).
[ -n "$CONF_SED" ] && sed -i '' "$CONF_SED" "$CONF"
{
  echo "mount c \"$GAME\""
  echo "c:"
  [ -n "$MUTE" ] && echo "set SCBW_MUTE=1"
  [ -n "$FRAMES" ] && echo "set SCBW_FRAMES=$FRAMES"
  [ -n "$SHOTS" ] && echo "set SCBW_SHOTS=$SHOTS"
  [ -n "$WAV" ] && echo "set SCBW_WAV=$WAV"
  [ -n "$SCRIPT" ] && echo "set SCBW_SCRIPT=$SCRIPT"
  # ENV: more variables, space separated (e.g. ENV="SCBW_CHARACTERS=/tsave/chars").
  for e in $ENV; do echo "set $e"; done
  # AUTOTYPE: DOSBox-X keys typed into the emulated keyboard (tests the real input path).
  [ -n "$AUTOTYPE" ] && echo "autotype $AUTOTYPE"
  echo "SCBW.EXE $ARGS > OUT.TXT"
  [ -n "$FRAMES$SCRIPT" ] && echo "exit"
} >> "$CONF"
cd "$GAME"
rm -f OUT.TXT scbw.log
dosbox-x -conf "$CONF" -nopromptfolder -fastlaunch ${DOSBOX_ARGS} >/dev/null 2>&1
