Notched Music @VERSION@  —  a music player that cuts frequencies out of music

Run it right here, nothing is installed:

    ./notched-music

Add a song or a whole folder (File ▸ Add files, or drag it into the window),
press Space, and you are listening.  The window shows six filters; filter 1
starts as a notch at 4000 Hz and the rest are off.  Each one can be a notch, a
bell, a shelf or a cut, and the small ÷2 / ×2 buttons move it by an octave.  To
find the frequency that matters for you, switch on the "Probe tone" row below
the filters, move the tone (or press [ and ] for whole octaves) until it
matches your tinnitus, and press "Copy to filter".  Everything you change is
stored automatically and comes back next time.

If you want it in your application menu:

    ./install.sh

Options worth knowing:

    ./notched-music --list-devices      which sound outputs exist
    ./notched-music -d NAME song.mp3    play through a particular output
    ./notched-music --selftest          check the maths, needs no sound card
    ./notched-music --report            print measured filter depths/widths

README.md is the long version, docs/USAGE.md explains every control, and
docs/DEVELOPMENT.md describes the internals.  Licensed under the Apache
License 2.0 (LICENSE, NOTICE).  No telemetry, no network access, your files
are never modified.
