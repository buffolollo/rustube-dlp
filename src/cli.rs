use clap::Parser;

/// Native yt-dlp in pure Rust. YouTube / YouTube Music / SoundCloud / Facebook.
/// No Python. No JavaScript runtime. No external JS engine.
#[derive(Parser, Debug, Clone)]
#[command(name = "rustube-dlp", version, about = "Native yt-dlp in pure Rust (YouTube / YouTube Music / SoundCloud / Facebook)", long_about = None)]
pub struct Cli {
    /// URL or video ID(s) to download. YouTube / youtu.be / music.youtube.com / shorts,
    /// SoundCloud track/API URLs, or Facebook public video/reel/watch/share/post URLs.
    /// Search inputs also accepted: ytsearch:<q>, ytsearch<N>:<q>, ytsearchall:<q>,
    /// ytmsearch:<q> (YouTube Music), ytmsearch<N>:<q>, ytmsearchall:<q>,
    /// scsearch:<q> / scsearch<N>:<q> / scsearchall:<q> (SoundCloud),
    /// youtube.com/results?search_query=<q>, music.youtube.com/search?q=<q>,
    /// soundcloud.com/search?q=<q>, or bare words (see --default-search;
    /// unquoted words are joined into one query).
    pub urls: Vec<String>,

    /// Prefix for bare (non-URL) inputs: auto (guess YouTube search), auto_warning,
    /// error, ytsearch, ytsearchall, ytmsearch, ytmsearchall, scsearch, scsearchall
    /// (plus ytmusicsearch*/soundcloudsearch* aliases). Default: auto.
    #[arg(long = "default-search", value_name = "PREFIX", default_value = "auto")]
    pub default_search: String,

    /// For search inputs: list flat entries (no per-video extraction/download).
    /// Accepted (no-op) for plain video URLs, like --no-playlist in v1.
    #[arg(long = "flat-playlist")]
    pub flat_playlist: bool,

    /// Video format code(s) to download, e.g. bestvideo+bestaudio, 18, best[height<=720]
    #[arg(short = 'f', long = "format", value_name = "FORMAT")]
    pub format: Option<String>,

    /// Print available formats and exit (like yt-dlp -F)
    #[arg(short = 'F', long = "list-formats")]
    pub list_formats: bool,

    /// Dump the info dict as JSON (-j)
    #[arg(short = 'j', long = "dump-json")]
    pub dump_json: bool,

    /// Dump the info dict as a single JSON object (-J, like yt-dlp)
    #[arg(short = 'J', long = "dump-single-json")]
    pub dump_single_json: bool,

    /// Write info JSON to <title>.info.json
    #[arg(long = "write-info-json")]
    pub write_info_json: bool,

    /// Do not download (simulate)
    #[arg(short = 's', long = "simulate", alias = "no-download")]
    pub simulate: bool,

    /// Extract audio only (-x)
    #[arg(short = 'x', long = "extract-audio")]
    pub extract_audio: bool,

    /// Audio format for -x: best, mp3, m4a, opus, flac, wav
    #[arg(long = "audio-format", value_name = "FMT", default_value = "best")]
    pub audio_format: String,

    /// Audio quality for -x (0-10, 0=best); only for lossy conversions via ffmpeg
    #[arg(long = "audio-quality", value_name = "Q", default_value_t = 5)]
    pub audio_quality: u8,

    /// Output filename template. Supported: %(title)s %(id)s %(ext)s %(uploader)s %(upload_date)s %(duration)s %(format_id)s
    #[arg(short = 'o', long = "output", value_name = "TEMPLATE")]
    pub output: Option<String>,

    /// Directory to write files into (-P). Default: current directory.
    #[arg(short = 'P', long = "paths", value_name = "HOME")]
    pub paths: Option<String>,

    /// Restrict filenames to ASCII-safe characters
    #[arg(long = "restrict-filenames")]
    pub restrict_filenames: bool,

    /// Playlists are not expanded in v1; accepted for yt-dlp compatibility.
    #[arg(short = 't', long = "no-playlist")]
    pub no_playlist: bool,

    /// Resume .part download where possible (-c)
    #[arg(short = 'c', long = "continue")]
    pub continue_download: bool,

    /// Number of concurrent ranged chunks per file (-N). 1 = single stream.
    #[arg(short = 'N', long = "concurrent-fragments", value_name = "N", default_value_t = 8)]
    pub concurrent_fragments: usize,

    /// Paths to ffmpeg/ffprobe (default: search PATH)
    #[arg(long = "ffmpeg-location", value_name = "PATH")]
    pub ffmpeg_location: Option<String>,

    /// Sub-URLs from a batch file, one per line (-a)
    #[arg(short = 'a', long = "batch-file", value_name = "FILE")]
    pub batch_file: Option<String>,

    /// Print the direct stream URL(s) and exit (-g). Combined formats print one URL per line (video, then audio).
    #[arg(short = 'g', long = "get-url")]
    pub get_url: bool,

    /// Print only title / id / duration (each on its own line)
    #[arg(long = "get-title")]
    pub get_title: bool,
    #[arg(long = "get-id")]
    pub get_id: bool,
    #[arg(long = "get-duration")]
    pub get_duration: bool,

    /// Force InnerTube player clients, comma-separated (e.g. android,ios,web). Default: android,android_vr,ios,web
    #[arg(long = "youtube-client", value_name = "CLIENTS")]
    pub youtube_client: Option<String>,

    /// Base URL of a bgutil-compatible POT provider (e.g. http://127.0.0.1:4416). When set, a fresh token is minted at the moment SABR attestation becomes pending.
    #[arg(long = "pot-provider-url", value_name = "URL")]
    pub pot_provider_url: Option<String>,

    /// PO Token (base64url, e.g. from a bgutil POT provider) for SABR attestation. Required to finish SABR streams the server gates behind attestation.
    #[arg(long = "po-token", value_name = "TOKEN")]
    pub po_token: Option<String>,

    /// HTTP proxy URL
    #[arg(long = "proxy", value_name = "URL")]
    pub proxy: Option<String>,

    /// Directory for player JS cache (overrides YTDLP_RUST_CACHE_DIR; useful on Android).
    #[arg(long = "cache-dir", value_name = "DIR")]
    pub cache_dir: Option<String>,

    /// Do not read or write the on-disk player JS cache.
    #[arg(long = "no-cache-dir")]
    pub no_cache_dir: bool,

    /// Cookies file (Netscape format, e.g. exported from your browser) sent on all requests; bypasses bot sign-in checks when the IP is flagged.
    #[arg(long = "cookies", value_name = "FILE")]
    pub cookies: Option<String>,

    /// Print verbose/extraction progress
    #[arg(long = "verbose")]
    pub verbose: bool,

    /// Suppress progress / informational output
    #[arg(short = 'q', long = "quiet")]
    pub quiet: bool,

    /// Suppress warnings
    #[arg(long = "no-warnings")]
    pub no_warnings: bool,
}
