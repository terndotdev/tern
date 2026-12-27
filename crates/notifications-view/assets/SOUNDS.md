# Notification sounds

The two sounds are upstream's (`apps/web/src/assets`), dedicated to the public domain under CC0 1.0 Universal.

- `notification-completion.mp3` is derived from Notification Sound 1 by deadrobotmusic: https://freesound.org/people/deadrobotmusic/sounds/750607/
- `notification-input.mp3` is derived from Notification Sound 3 by deadrobotmusic: https://freesound.org/people/deadrobotmusic/sounds/750609/

Linux and Windows use PCM copies of the same clips so playback needs no
MP3 decoder. To reproduce them, run this in the assets directory.

```sh
for clip in notification-completion notification-input; do
    ffmpeg -i "$clip.mp3" -bitexact -acodec pcm_s16le "$clip.wav"
done
```
