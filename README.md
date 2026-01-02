# Snapchat Memories Bulk Downloader
This is a very unpolished, rudimentary script that bulk downloads Snapchat memories from a Snapchat data export and tags with the appropriate datetime + GPS location.

I don't plan to polish this or maintain this, so **USE AT YOUR RISK**.

## Requirements
This shells out to [`ffmpeg`](https://github.com/FFmpeg/FFmpeg) and [ImageMagick](https://imagemagick.org/#gsc.tab=0) to merge the original photo + Snapchat caption/filter, as Snapchat's data export gives both the original photo and the caption/filter separately.

This shells out to [`exiftool`](https://exiftool.org) to update the datetime and GPS location of each photo.


If you're on macOS, the easiest steps are:
1. Install [Homebrew](https://brew.sh).
2. Install [Rust toolchain](https://rustup.rs).
3. `brew install ffmpeg imagemagick exiftool`

### Optional
If you wish to import the photos into Apple Photos, I recommend using [`osxphotos`](https://github.com/RhetTbull/osxphotos). You can install this using Homebrew per [these instructions](https://github.com/RhetTbull/osxphotos?tab=readme-ov-file#installation-using-brew).

## Usage
1. Request an export of your memories here: https://accounts.snapchat.com/v2/download-my-data
    * Select "Export your Memories" then click "Request Only Memories".
2. Wait for your export to complete, then download the file. Unzip the file.
3. Clone this repository and `cd` into it.
4. Run `cargo run --release -- PATH/TO/MEMORIES/FOLDER`.

Once this completes, the files you care about are in `PATH/TO/MEMORIES/FOLDER/downloads` and start with `snapchat-`.

### Import to Apple Photos via `osxphotos`
You can then import your memories into Apple Photos with `osxphotos import -R --album="Snapchat Memories" PATH/TO/MEMORIES/FOLDER/downloads/snapchat-*`.
