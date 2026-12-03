#!/bin/sh
# Screenshot the whole :471 display to $1.
ffmpeg -loglevel error -y -f x11grab -video_size 1600x1000 -i :471 -frames:v 1 "$1"
