FFmpeg
======

Pinned upstream FFmpeg 8.0.3, built statically against mlibc. Configure
enables only the file protocol, the Matroska/MOV/MP4 demuxers, the
H.264/HEVC/VP9/AAC/MP3/FLAC parsers and decoders, and the core libraries.
No network, external codecs or programs are built.

avfilter, swresample and swscale are enabled: mpv's audio and video filter
chains call them directly, and a build without them leaves the player's
filter graph unresolved at link time.
