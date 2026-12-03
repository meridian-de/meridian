//! The symbolic drawings on the 16 grid, as SVG: strokes 1.5 wide with round
//! ends and joins in the ink, dots and small parts filled, parts a level does
//! not reach at 30%. A path with the id `slash` is a state turned off; the
//! outlining cuts a gap round it.

/// Each icon's context, name and drawing.
pub const ICONS: &[(&str, &str, &str)] = &[
    (
        "places",
        "folder",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.5 4.25A1.5 1.5 0 0 1 3 2.75H6.5L8 4.25H13A1.5 2 0 0 1 14.5 6.25V12.75A1.5 1.5 0 0 1 13 14.25H3A1.5 1.5 0 0 1 1.5 12.75Z" /></g>"##,
    ),
    (
        "places",
        "folder-open",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.75 13V4.25A1 1.5 0 0 1 2.75 2.75H6L8 5H11.75A1.5 1 0 0 1 13.25 6V7.5" /><path d="M1.75 13.25L3.593 7.5H14.75L13.01 13.25Z" /></g>"##,
    ),
    (
        "places",
        "user-home",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.5 7.25L8 1.75L14.5 7.25" /><path d="M3 5.75V13.25A1.75 1.25 0 0 0 4.75 14.5H11.25A1.75 1.25 0 0 0 13 13.25V5.75" /><path d="M6 14.5V10.5H10V14.5" /></g>"##,
    ),
    (
        "places",
        "user-desktop",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.762 2.25L13.238 2.25C14.426 2.25 14.75 2.654 14.75 3.842L14.75 9.998C14.75 11.186 14.426 11.75 13.238 11.75L2.762 11.75C1.574 11.75 1.25 11.186 1.25 9.998L1.25 3.842C1.25 2.654 1.574 2.25 2.762 2.25Z" /><path d="M8 11.75V13.75M5.5 13.75H10.5" /></g>"##,
    ),
    (
        "places",
        "folder-documents",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3 14.75V1.25H9L13 5.25V14.75ZM9 1.25V5.25H13" /></g>"##,
    ),
    (
        "places",
        "folder-templates",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.75 14.25V5.25h5.5l3 3v6zM7.25 5.25v3h3"/><path d="M5.25 1.75h1.5M9 1.75h1.5M12.75 1.75h1.5v1.5M14.25 5.5v1.5M14.25 9.25v1.5M12.5 12.25h1.75"/></g>"##,
    ),
    (
        "places",
        "folder-download",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M8 1.25V10.75M3.75 7L8 10.75L12.25 7M2.25 14.75H13.75" /></g>"##,
    ),
    (
        "places",
        "folder-music",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5.5 13V3.25L13.75 1.75V11" /><circle cx="4" cy="13" r="1.5" /><circle cx="11.75" cy="11" r="2" /></g>"##,
    ),
    (
        "places",
        "folder-pictures",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.188 2.75L12.812 2.75C14.188 2.75 14.75 3.062 14.75 4.438L14.75 11.562C14.75 12.938 14.188 13.25 12.812 13.25L3.188 13.25C1.812 13.25 1.25 12.938 1.25 11.562L1.25 4.438C1.25 3.062 1.812 2.75 3.188 2.75Z" /><path d="M1.25 11.25L5.25 7.75L8.75 11.25L10.75 9.75L14.75 13.25" /></g><circle cx="10.75" cy="6" r="0.85" fill="#2e3436" />"##,
    ),
    (
        "places",
        "folder-videos",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4.062 2.75L11.938 2.75C13.987 2.75 14.75 3.263 14.75 5.312L14.75 10.688C14.75 12.737 13.987 13.25 11.938 13.25L4.062 13.25C2.013 13.25 1.25 12.737 1.25 10.688L1.25 5.312C1.25 3.263 2.013 2.75 4.062 2.75Z" /></g><path d="M6.25 5.625V10.375L10.5 8Z" fill="#2e3436" />"##,
    ),
    (
        "places",
        "folder-publicshare",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="6" cy="5" r="2.25" /><path d="M1.75 14.25V13.25A4.328 4.328 0 0 1 10.25 13.25V14.25Z" /><circle cx="11.5" cy="4.25" r="1.75" /><path d="M12.481 8.611A3.819 3.819 0 0 1 14.75 12.176V13.25H12.75" /></g>"##,
    ),
    (
        "places",
        "folder-remote",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="6.75" /><ellipse cx="8" cy="8" rx="2.75" ry="6.75" /><path d="M1.5 7.75H14.5" /></g>"##,
    ),
    (
        "places",
        "user-trash",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.75 3.25H14.25M5.75 3.25V1.75H10.25V3.25M5.75 3.25L10.25 3.25C12.247 3.25 13 4.055 13 6L13 11.75C13 14.062 12.247 14.5 10.25 14.5L5.75 14.5C3.753 14.5 3 14.062 3 11.75L3 6C3 4.055 3.753 3.25 5.75 3.25Z" /></g>"##,
    ),
    (
        "places",
        "user-trash-full",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.75 3.25H14.25M5.75 3.25V1.75H10.25V3.25M5.75 3.25L10.25 3.25C12.247 3.25 13 4.055 13 6L13 11.75C13 14.062 12.247 14.5 10.25 14.5L5.75 14.5C3.753 14.5 3 14.062 3 11.75L3 6C3 4.055 3.753 3.25 5.75 3.25Z" /><path d="M6.25 6.25V11.25M9.75 6.25V11.25" /></g>"##,
    ),
    (
        "places",
        "network-server",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5.5 1.25L10.5 1.25C12.18 1.25 12.75 1.66 12.75 3L12.75 13C12.75 14.34 12.18 14.75 10.5 14.75L5.5 14.75C3.82 14.75 3.25 14.34 3.25 13L3.25 3C3.25 1.66 3.82 1.25 5.5 1.25Z" /><path d="M6.25 4.25H9.75M6.25 7.75H9.75" /></g><circle cx="8" cy="11.75" r="0.85" fill="#2e3436" />"##,
    ),
    (
        "places",
        "folder-activities",
        r##"<circle cx="13.25" cy="8.0" r="1.6" fill="#2e3436"/><circle cx="10.62" cy="12.55" r="1.6" fill="#2e3436"/><circle cx="5.38" cy="12.55" r="1.6" fill="#2e3436"/><circle cx="2.75" cy="8.0" r="1.6" fill="#2e3436"/><circle cx="5.37" cy="3.45" r="1.6" fill="#2e3436"/><circle cx="10.62" cy="3.45" r="1.6" fill="#2e3436"/>"##,
    ),
    (
        "places",
        "folder-backup",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.50 9.75L12.50 9.75C13.87 9.75 14.25 10.13 14.25 11.50L14.25 12.50C14.25 13.87 13.87 14.25 12.50 14.25L3.50 14.25C2.13 14.25 1.75 13.87 1.75 12.50L1.75 11.50C1.75 10.13 2.13 9.75 3.50 9.75z"/><path d="M4.5 7.25a4 4 0 0 1 7-2.5"/><path d="M11.75 1.75v3.25H8.5"/></g><circle cx="11" cy="12" r="0.75" fill="#2e3436"/>"##,
    ),
    (
        "places",
        "folder-books",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M8 3.75C6.5 2.5 4.25 2 1.75 2.25v10c2.5-.25 4.75.25 6.25 1.5 1.5-1.25 3.75-1.75 6.25-1.5v-10C11.75 2 9.5 2.5 8 3.75zM8 3.75v10"/></g>"##,
    ),
    (
        "places",
        "folder-cloud",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4.25 12.25H11.75A2.891 2.891 0 0 0 12.416 6.728A4.206 4.206 0 0 0 4.215 6.843A2.839 2.839 0 0 0 4.25 12.25Z" /></g>"##,
    ),
    (
        "places",
        "folder-favorites",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M8 1.25L10.25 5.372L14.75 6.053L11.369 9.35L12.169 14L8 11.763L3.831 14L4.631 9.35L1.25 6.053L5.75 5.372Z" /></g>"##,
    ),
    (
        "places",
        "folder-git",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="4" cy="3.25" r="1.5" /><circle cx="4" cy="12.75" r="1.5" /><circle cx="12" cy="5.75" r="2" /><path d="M4 4.75V11.25M12 7.75C12 10.75 8.5 11.25 4 11.25" /></g>"##,
    ),
    (
        "places",
        "folder-image-people",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4.43 1.5L11.57 1.5C14.014 1.5 14.5 1.986 14.5 4.43L14.5 11.57C14.5 14.014 14.014 14.5 11.57 14.5L4.43 14.5C1.986 14.5 1.5 14.014 1.5 11.57L1.5 4.43C1.5 1.986 1.986 1.5 4.43 1.5Z" /><circle cx="8" cy="6.25" r="1.75" /><path d="M3.75 14.5V14A4.184 3.068 0 0 1 12.25 14V14.5" /></g>"##,
    ),
    (
        "places",
        "folder-notes",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4.35 1.75L11.65 1.75C13.29 1.75 13.75 2.21 13.75 3.85L13.75 12.15C13.75 13.79 13.29 14.25 11.65 14.25L4.35 14.25C2.71 14.25 2.25 13.79 2.25 12.15L2.25 3.85C2.25 2.21 2.71 1.75 4.35 1.75z"/><path d="M5.25 8.5h5.5M5.25 11.25h3.5"/></g><circle cx="5.25" cy="5" r="0.85" fill="#2e3436"/><circle cx="8" cy="5" r="0.85" fill="#2e3436"/><circle cx="10.75" cy="5" r="0.85" fill="#2e3436"/>"##,
    ),
    (
        "places",
        "folder-projects",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.649 4.25L12.351 4.25C14.181 4.25 14.5 4.887 14.5 6.717L14.5 11.793C14.5 13.623 14.181 14 12.351 14L3.649 14C1.819 14 1.5 13.623 1.5 11.793L1.5 6.717C1.5 4.887 1.819 4.25 3.649 4.25Z" /><path d="M5.25 4.25V2.75A1.5 1 0 0 1 6.75 1.75H9.25A1.5 1 0 0 1 10.75 2.75V4.25" /></g>"##,
    ),
    (
        "places",
        "folder-root",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2 5H14M2 11H14M5.5 1.5L4.5 14.5M11.5 1.5L10.5 14.5" /></g>"##,
    ),
    (
        "places",
        "folder-temp",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.25 1.25H12.75M3.25 14.75H12.75M4.25 1.25C4.25 5.75 11.75 6.75 11.75 8S4.25 10.25 4.25 14.75M11.75 1.25C11.75 5.75 4.25 6.75 4.25 8S11.75 10.25 11.75 14.75"/></g>"##,
    ),
    (
        "places",
        "folder-torrent",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3 2V8.5A5 5 0 0 0 13 8.5V2M3 2H5.75M10.25 2H13" /></g>"##,
    ),
    (
        "places",
        "folder-visiting",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4.85 1.25L11.15 1.25C12.79 1.25 13.25 1.71 13.25 3.35L13.25 12.65C13.25 14.29 12.79 14.75 11.15 14.75L4.85 14.75C3.21 14.75 2.75 14.29 2.75 12.65L2.75 3.35C2.75 1.71 3.21 1.25 4.85 1.25z"/><path d="M6.75 4h2.5"/><circle cx="8" cy="7.75" r="1.75"/><path d="M4.75 12.5a3.25 2.5 0 0 1 6.5 0"/></g>"##,
    ),
    (
        "mimetypes",
        "application-x-generic",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3 14.75V1.25H9L13 5.25V14.75ZM9 1.25V5.25H13" /></g>"##,
    ),
    (
        "mimetypes",
        "text-x-generic",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3 14.75V1.25H9L13 5.25V14.75ZM9 1.25V5.25H13" /><path d="M6 8.25H10M6 11.25H8.5" /></g>"##,
    ),
    (
        "mimetypes",
        "x-office-document",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3 14.75V1.25H9L13 5.25V14.75ZM9 1.25V5.25H13" /><path d="M6 8.25H10M6 11.25H10" /></g>"##,
    ),
    (
        "mimetypes",
        "image-x-generic",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.188 2.75L12.812 2.75C14.188 2.75 14.75 3.062 14.75 4.438L14.75 11.562C14.75 12.938 14.188 13.25 12.812 13.25L3.188 13.25C1.812 13.25 1.25 12.938 1.25 11.562L1.25 4.438C1.25 3.062 1.812 2.75 3.188 2.75Z" /><path d="M1.25 11.25L5.25 7.75L8.75 11.25L10.75 9.75L14.75 13.25" /></g><circle cx="10.75" cy="6" r="0.85" fill="#2e3436" />"##,
    ),
    (
        "mimetypes",
        "audio-x-generic",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5.5 13V3.25L13.75 1.75V11" /><circle cx="4" cy="13" r="1.5" /><circle cx="11.75" cy="11" r="2" /></g>"##,
    ),
    (
        "mimetypes",
        "video-x-generic",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4.062 2.75L11.938 2.75C13.987 2.75 14.75 3.263 14.75 5.312L14.75 10.688C14.75 12.737 13.987 13.25 11.938 13.25L4.062 13.25C2.013 13.25 1.25 12.737 1.25 10.688L1.25 5.312C1.25 3.263 2.013 2.75 4.062 2.75Z" /></g><path d="M6.25 5.625V10.375L10.5 8Z" fill="#2e3436" />"##,
    ),
    (
        "mimetypes",
        "package-x-generic",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.65 1.75L13.35 1.75C14.45 1.75 14.75 2.05 14.75 3.15L14.75 4.35C14.75 5.45 14.45 5.75 13.35 5.75L2.65 5.75C1.55 5.75 1.25 5.45 1.25 4.35L1.25 3.15C1.25 2.05 1.55 1.75 2.65 1.75z"/><path d="M2.75 5.75v7a1.5 1.5 0 0 0 1.5 1.5h7.5a1.5 1.5 0 0 0 1.5-1.5v-7M6.5 9h3"/></g>"##,
    ),
    (
        "mimetypes",
        "text-x-script",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.35 2.25L12.65 2.25C14.29 2.25 14.75 2.71 14.75 4.35L14.75 11.65C14.75 13.29 14.29 13.75 12.65 13.75L3.35 13.75C1.71 13.75 1.25 13.29 1.25 11.65L1.25 4.35C1.25 2.71 1.71 2.25 3.35 2.25z"/><path d="M6 5.75L4 8l2 2.25M10 5.75L12 8l-2 2.25"/></g>"##,
    ),
    (
        "mimetypes",
        "x-office-spreadsheet",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.25 2L12.75 2C14.227 2 14.5 2.381 14.5 4.25L14.5 11.75C14.5 13.619 14.227 14 12.75 14L3.25 14C1.773 14 1.5 13.619 1.5 11.75L1.5 4.25C1.5 2.381 1.773 2 3.25 2Z" /><path d="M1.5 7H14.5M7.25 7V14" /></g>"##,
    ),
    (
        "mimetypes",
        "x-office-presentation",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.762 2.25L13.238 2.25C14.426 2.25 14.75 2.654 14.75 3.842L14.75 9.998C14.75 11.186 14.426 11.75 13.238 11.75L2.762 11.75C1.574 11.75 1.25 11.186 1.25 9.998L1.25 3.842C1.25 2.654 1.574 2.25 2.762 2.25Z" /><path d="M8 11.75V13.75M5.5 13.75H10.5" /><path d="M5.25 8.75V7.25M7.75 8.75V5.25M10.25 8.75V6.5" /></g>"##,
    ),
    (
        "mimetypes",
        "font-x-generic",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3 13.75L8 2.25L13 13.75M5 9.75H11" /></g>"##,
    ),
    (
        "mimetypes",
        "application-x-executable",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4.062 2.25L11.938 2.25C13.987 2.25 14.75 2.638 14.75 4.688L14.75 11.312C14.75 13.362 13.987 13.75 11.938 13.75L4.062 13.75C2.013 13.75 1.25 13.362 1.25 11.312L1.25 4.688C1.25 2.638 2.013 2.25 4.062 2.25Z" /><path d="M5 6L7.5 8.25L5 10.5M8.75 10.75H11.25" /></g>"##,
    ),
    (
        "mimetypes",
        "application-certificate",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="6.25" r="4" /><path d="M6 9.5V14.5L8 13.25L10 14.5V9.5" /></g>"##,
    ),
    (
        "mimetypes",
        "application-x-firmware",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5.828 4.25L10.172 4.25C11.463 4.25 11.75 4.537 11.75 5.828L11.75 10.172C11.75 11.463 11.463 11.75 10.172 11.75L5.828 11.75C4.537 11.75 4.25 11.463 4.25 10.172L4.25 5.828C4.25 4.537 4.537 4.25 5.828 4.25Z" /><path d="M6 1.25V4.25M10 1.25V4.25M6 11.75V14.75M10 11.75V14.75M1.25 6H4.25M1.25 10H4.25M11.75 6H14.75M11.75 10H14.75" /></g>"##,
    ),
    (
        "mimetypes",
        "application-x-sharedlib",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><rect x="1.25" y="5.25" width="8" height="5.5" rx="2.97" /><rect x="6.75" y="5.25" width="8" height="5.5" rx="2.97" /></g>"##,
    ),
    (
        "mimetypes",
        "inode-symlink",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.25 13.75C2.25 8 5.25 5.25 13.5 5.25M10.25 2L13.75 5.25L10.25 8.5" /></g>"##,
    ),
    (
        "mimetypes",
        "model-x-generic",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M8 1.25L14.25 4.75V11.25L8 14.75L1.75 11.25V4.75ZM1.75 4.75L8 8.25L14.25 4.75M8 8.25V14.75" /></g>"##,
    ),
    (
        "mimetypes",
        "x-office-address-book",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.35 2.75L12.65 2.75C14.29 2.75 14.75 3.21 14.75 4.85L14.75 11.15C14.75 12.79 14.29 13.25 12.65 13.25L3.35 13.25C1.71 13.25 1.25 12.79 1.25 11.15L1.25 4.85C1.25 3.21 1.71 2.75 3.35 2.75z"/><circle cx="5.75" cy="6.75" r="1.6"/><path d="M3.25 11.25a2.5 2 0 0 1 5 0M10 6.25h2.25M10 9.25h2.25"/></g>"##,
    ),
    (
        "mimetypes",
        "x-office-calendar",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.994 3L12.006 3C13.806 3 14.25 3.566 14.25 5.366L14.25 12.28C14.25 14.08 13.806 14.5 12.006 14.5L3.994 14.5C2.194 14.5 1.75 14.08 1.75 12.28L1.75 5.366C1.75 3.566 2.194 3 3.994 3Z" /><path d="M1.75 7H14.25M5.5 1.25V4M10.5 1.25V4" /></g>"##,
    ),
    (
        "mimetypes",
        "x-office-drawing",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4.75 11.25C5.75 7.5 7.75 5.5 11.25 4.75"/><path d="M2.30 11.25L3.70 11.25C4.52 11.25 4.75 11.48 4.75 12.30L4.75 13.70C4.75 14.52 4.52 14.75 3.70 14.75L2.30 14.75C1.48 14.75 1.25 14.52 1.25 13.70L1.25 12.30C1.25 11.48 1.48 11.25 2.30 11.25z"/><path d="M12.30 1.25L13.70 1.25C14.52 1.25 14.75 1.48 14.75 2.30L14.75 3.70C14.75 4.52 14.52 4.75 13.70 4.75L12.30 4.75C11.48 4.75 11.25 4.52 11.25 3.70L11.25 2.30C11.25 1.48 11.48 1.25 12.30 1.25z"/></g>"##,
    ),
    (
        "devices",
        "computer",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.25 9.75V3.75A1 1 0 0 1 4.25 2.75H11.75A1 1 0 0 1 12.75 3.75V9.75" /><path d="M1.25 12.75H14.75" /></g>"##,
    ),
    (
        "devices",
        "video-display",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.762 2.25L13.238 2.25C14.426 2.25 14.75 2.654 14.75 3.842L14.75 9.998C14.75 11.186 14.426 11.75 13.238 11.75L2.762 11.75C1.574 11.75 1.25 11.186 1.25 9.998L1.25 3.842C1.25 2.654 1.574 2.25 2.762 2.25Z" /><path d="M8 11.75V13.75M5.5 13.75H10.5" /></g>"##,
    ),
    (
        "devices",
        "drive-harddisk",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4.062 3.75L11.938 3.75C13.987 3.75 14.75 4.513 14.75 6.562L14.75 9.438C14.75 11.487 13.987 12.25 11.938 12.25L4.062 12.25C2.013 12.25 1.25 11.487 1.25 9.438L1.25 6.562C1.25 4.513 2.013 3.75 4.062 3.75Z" /></g><circle cx="11" cy="8" r="0.9" fill="#2e3436" />"##,
    ),
    (
        "devices",
        "drive-multidisk",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.842 1.25L12.158 1.25C13.346 1.25 13.75 1.574 13.75 2.762L13.75 5.138C13.75 6.326 13.346 6.75 12.158 6.75L3.842 6.75C2.654 6.75 2.25 6.326 2.25 5.138L2.25 2.762C2.25 1.574 2.654 1.25 3.842 1.25Z" /><path d="M3.842 9.25L12.158 9.25C13.346 9.25 13.75 9.674 13.75 10.862L13.75 13.238C13.75 14.426 13.346 14.75 12.158 14.75L3.842 14.75C2.654 14.75 2.25 14.426 2.25 13.238L2.25 10.862C2.25 9.674 2.654 9.25 3.842 9.25Z" /></g><circle cx="10.75" cy="3.75" r="0.75" fill="#2e3436" /><circle cx="10.75" cy="12.25" r="0.75" fill="#2e3436" />"##,
    ),
    (
        "devices",
        "drive-removable-media",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5.75 4.75V1.75H10.25V4.75" /><path d="M6.612 4.75L9.388 4.75C11.368 4.75 11.75 5.235 11.75 7.215L11.75 12.407C11.75 14.386 11.368 14.75 9.388 14.75L6.612 14.75C4.632 14.75 4.25 14.386 4.25 12.407L4.25 7.215C4.25 5.235 4.632 4.75 6.612 4.75Z" /></g>"##,
    ),
    (
        "devices",
        "media-flash",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.75 1.5H9.5L13 5V13.5A1 1 0 0 1 12 14.5H3.75A1 1 0 0 1 2.75 13.5V2.5A1 1 0 0 1 3.75 1.5Z" /></g><path d="M4.75 4.25H5.75V6.5H4.75ZM6.75 4.25H7.75V6.5H6.75ZM8.75 4.25H9.75V6.5H8.75Z" fill="#2e3436" />"##,
    ),
    (
        "devices",
        "media-floppy",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.25 1.25H11.25L14.25 4.25V13.75A1.5 1 0 0 1 12.75 14.75H2.25A1 1 0 0 1 1.25 13.75V2.25A1 1 0 0 1 2.25 1.25Z" /><path d="M5 1.25V5H10.25V1.25M4.75 14.75V11H11.25V14.75" /></g>"##,
    ),
    (
        "devices",
        "media-optical",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="6.75" /></g><circle cx="8" cy="8" r="1.1" fill="#2e3436" />"##,
    ),
    (
        "devices",
        "drive-optical",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4.062 4.75L11.938 4.75C13.987 4.75 14.75 5.138 14.75 7.188L14.75 8.188C14.75 10.237 13.987 10.75 11.938 10.75L4.062 10.75C2.013 10.75 1.25 10.237 1.25 8.188L1.25 7.188C1.25 5.138 2.013 4.75 4.062 4.75Z" /><path d="M4.75 7.75H8" /></g><circle cx="11.25" cy="7.75" r="0.75" fill="#2e3436" />"##,
    ),
    (
        "devices",
        "phone",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M6.5 1.25L9.5 1.25C11.1 1.25 11.75 1.66 11.75 3L11.75 13C11.75 14.34 11.1 14.75 9.5 14.75L6.5 14.75C4.9 14.75 4.25 14.34 4.25 13L4.25 3C4.25 1.66 4.9 1.25 6.5 1.25Z" /><path d="M7.25 12.25H8.75" /></g>"##,
    ),
    (
        "devices",
        "tablet",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5 1.25L11 1.25C12.72 1.25 13.25 1.66 13.25 3L13.25 13C13.25 14.34 12.72 14.75 11 14.75L5 14.75C3.28 14.75 2.75 14.34 2.75 13L2.75 3C2.75 1.66 3.28 1.25 5 1.25Z" /><path d="M7.25 12.25H8.75" /></g>"##,
    ),
    (
        "devices",
        "ebook-reader",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4.922 1.25L11.078 1.25C12.266 1.25 12.75 1.574 12.75 2.762L12.75 13.238C12.75 14.426 12.266 14.75 11.078 14.75L4.922 14.75C3.734 14.75 3.25 14.426 3.25 13.238L3.25 2.762C3.25 1.574 3.734 1.25 4.922 1.25Z" /><path d="M6.25 5.25H9.75M6.25 7.75H9.75M6.25 10.25H8.25" /></g>"##,
    ),
    (
        "devices",
        "multimedia-player",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5.5 1.25L10.5 1.25C12.18 1.25 12.75 1.66 12.75 3L12.75 13C12.75 14.34 12.18 14.75 10.5 14.75L5.5 14.75C3.82 14.75 3.25 14.34 3.25 13L3.25 3C3.25 1.66 3.82 1.25 5.5 1.25Z" /><circle cx="8" cy="10" r="1.75" /></g>"##,
    ),
    (
        "devices",
        "audio-headphones",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2 11V8A6.25 6.25 0 0 1 14 8V11" /><path d="M2.75 10L3.25 10C4.275 10 4.75 10.163 4.75 11.188L4.75 13.25C4.75 14.275 4.275 14.75 3.25 14.75L2.75 14.75C1.725 14.75 1.25 14.275 1.25 13.25L1.25 11.188C1.25 10.163 1.725 10 2.75 10Z" /><path d="M12.75 10L13.25 10C14.275 10 14.75 10.163 14.75 11.188L14.75 13.25C14.75 14.275 14.275 14.75 13.25 14.75L12.75 14.75C11.725 14.75 11.25 14.275 11.25 13.25L11.25 11.188C11.25 10.163 11.725 10 12.75 10Z" /></g>"##,
    ),
    (
        "devices",
        "audio-headset",
        r##"<g transform="translate(0 -0.5)"><g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2 11V8A5.973 5.973 0 0 1 14 8V11" /><path d="M2.982 9.5L3.46 9.5C4.44 9.5 4.75 9.969 4.75 10.949L4.75 12.92C4.75 13.9 4.44 14.25 3.46 14.25L2.982 14.25C2.003 14.25 1.75 13.9 1.75 12.92L1.75 10.949C1.75 9.969 2.003 9.5 2.982 9.5Z" /><path d="M12.54 9.5L13.018 9.5C13.997 9.5 14.25 9.969 14.25 10.949L14.25 12.92C14.25 13.9 13.997 14.25 13.018 14.25L12.54 14.25C11.56 14.25 11.25 13.9 11.25 12.92L11.25 10.949C11.25 9.969 11.56 9.5 12.54 9.5Z" /><path d="M3 14.25C3 15 4 15.25 4.75 15.25H7" /></g></g>"##,
    ),
    (
        "devices",
        "audio-speakers",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5.5 1.25L10.5 1.25C12.18 1.25 12.75 1.66 12.75 3L12.75 13C12.75 14.34 12.18 14.75 10.5 14.75L5.5 14.75C3.82 14.75 3.25 14.34 3.25 13L3.25 3C3.25 1.66 3.82 1.25 5.5 1.25Z" /><circle cx="8" cy="9.75" r="1.75" /></g><circle cx="8" cy="4.25" r="0.75" fill="#2e3436" />"##,
    ),
    (
        "devices",
        "microphone",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><rect x="6.25" y="1.25" width="3.5" height="7.5" rx="1.89" /><path d="M3.25 7.5A4.59 4.59 0 0 0 12.75 7.5M8 12.25V14.75" /></g>"##,
    ),
    (
        "devices",
        "camera-photo",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.25 5.75A1.5 2 0 0 1 2.75 3.75H4.25L5.75 2.25H10.25L11.75 3.75H13.25A1.5 2 0 0 1 14.75 5.75V12.25A1.5 1.5 0 0 1 13.25 13.75H2.75A1.5 1.5 0 0 1 1.25 12.25Z" /><circle cx="8" cy="8.5" r="2.25" /></g>"##,
    ),
    (
        "devices",
        "camera-video",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.518 3.75L8.162 3.75C9.933 3.75 10.25 4.447 10.25 6.218L10.25 9.782C10.25 11.553 9.933 12.25 8.162 12.25L3.518 12.25C1.747 12.25 1.25 11.553 1.25 9.782L1.25 6.218C1.25 4.447 1.747 3.75 3.518 3.75Z" /><path d="M10.25 7L14.75 5V11L10.25 9" /></g>"##,
    ),
    (
        "devices",
        "camera-web",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="6.5" r="5.25" /><path d="M8 11.75V14.75M5 14.75H11" /></g><circle cx="8" cy="6.5" r="1.25" fill="#2e3436" />"##,
    ),
    (
        "devices",
        "printer",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4.25 5.25V2.25H11.75V5.25" /><path d="M3 5.25L13 5.25C14.34 5.25 14.75 5.44 14.75 7L14.75 9C14.75 10.56 14.34 10.75 13 10.75L3 10.75C1.66 10.75 1.25 10.56 1.25 9L1.25 7C1.25 5.44 1.66 5.25 3 5.25Z" /><path d="M4.25 9V13.75H11.75V9" /></g>"##,
    ),
    (
        "devices",
        "scanner",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3 6.25L13 6.25C14.34 6.25 14.75 6.52 14.75 8L14.75 11C14.75 12.72 14.34 13.25 13 13.25L3 13.25C1.66 13.25 1.25 12.72 1.25 11L1.25 8C1.25 6.52 1.66 6.25 3 6.25Z" /><path d="M2 3.25L14 5.25" /></g><circle cx="11" cy="10.25" r="0.75" fill="#2e3436" />"##,
    ),
    (
        "devices",
        "input-keyboard",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3 3.25L13 3.25C14.34 3.25 14.75 3.82 14.75 5.5L14.75 10.5C14.75 12.18 14.34 12.75 13 12.75L3 12.75C1.66 12.75 1.25 12.18 1.25 10.5L1.25 5.5C1.25 3.82 1.66 3.25 3 3.25Z" /><path d="M5.25 9.75H10.75" /></g><circle cx="3.75" cy="6.75" r="0.75" fill="#2e3436" /><circle cx="6.75" cy="6.75" r="0.75" fill="#2e3436" /><circle cx="9.25" cy="6.75" r="0.75" fill="#2e3436" /><circle cx="12.25" cy="6.75" r="0.75" fill="#2e3436" />"##,
    ),
    (
        "devices",
        "input-mouse",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><rect x="3.75" y="1.25" width="8.5" height="13.5" rx="4.05" /><path d="M8 3.75V6" /></g>"##,
    ),
    (
        "devices",
        "input-gaming",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5.25 2.75h5.5a3.25 3.25 0 0 1 3.1 2.3l.9 5.9a1.6 1.6 0 0 1-2.6 1.3L10.5 10.25h-5l-1.65 2a1.6 1.6 0 0 1-2.6-1.3l.9-5.9A3.25 3.25 0 0 1 5.25 2.75z"/></g><circle cx="5.25" cy="6.75" r="0.95" fill="#2e3436"/><circle cx="10.75" cy="6.75" r="0.95" fill="#2e3436"/>"##,
    ),
    (
        "devices",
        "input-tablet",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3 3.25L13 3.25C14.34 3.25 14.75 3.82 14.75 5.5L14.75 10.5C14.75 12.18 14.34 12.75 13 12.75L3 12.75C1.66 12.75 1.25 12.18 1.25 10.5L1.25 5.5C1.25 3.82 1.66 3.25 3 3.25Z" /><path d="M7.25 9.75L10.25 6.75" /></g>"##,
    ),
    (
        "devices",
        "modem",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3 8.25L13 8.25C14.34 8.25 14.75 8.68 14.75 10L14.75 12C14.75 13.26 14.34 13.75 13 13.75L3 13.75C1.66 13.75 1.25 13.26 1.25 12L1.25 10C1.25 8.68 1.66 8.25 3 8.25Z" /><path d="M4 8.25L3 2.25M12 8.25L13 2.25" /></g><circle cx="4.25" cy="10.75" r="0.75" fill="#2e3436" /><circle cx="7.25" cy="10.75" r="0.75" fill="#2e3436" />"##,
    ),
    (
        "actions",
        "edit-copy",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M7.514 4.25L11.726 4.25C14.091 4.25 14.75 5.149 14.75 7.514L14.75 11.726C14.75 14.091 14.091 14.75 11.726 14.75L7.514 14.75C5.149 14.75 4.25 14.091 4.25 11.726L4.25 7.514C4.25 5.149 5.149 4.25 7.514 4.25Z" /><path d="M1.25 10.25V2.25A1 1 0 0 1 2.25 1.25H10.25" /></g>"##,
    ),
    (
        "actions",
        "edit-paste",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5.75 2.75H4.25A1.5 1.5 0 0 0 2.75 4.25V12.75A1.5 1.5 0 0 0 4.25 14.25H11.75A1.5 1.5 0 0 0 13.25 12.75V4.25A1.5 1.5 0 0 0 11.75 2.75H10.25" /><path d="M6.674 1.25L9.326 1.25C10.232 1.25 10.25 1.348 10.25 2.254L10.25 3.248C10.25 4.155 10.232 4.25 9.326 4.25L6.674 4.25C5.768 4.25 5.75 4.155 5.75 3.248L5.75 2.254C5.75 1.348 5.768 1.25 6.674 1.25Z" /></g>"##,
    ),
    (
        "actions",
        "edit-undo",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5 2L1.25 5.25L5 8.5M1.25 5.25H9.75A4.375 4.375 0 0 1 9.75 13.75H7" /></g>"##,
    ),
    (
        "actions",
        "edit-redo",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M11 2L14.75 5.25L11 8.5M14.75 5.25H6.25A4.375 4.375 0 0 0 6.25 13.75H9" /></g>"##,
    ),
    (
        "actions",
        "edit-clear",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5.5 2.75H13A1.5 1.5 0 0 1 14.5 4.25V11.75A1.5 1.5 0 0 1 13 13.25H5.5L1.25 8Z" /><path d="M7.75 6.25L11.75 9.75M11.75 6.25L7.75 9.75" /></g>"##,
    ),
    (
        "actions",
        "document-save",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M8 1.25V10.25M4 7L8 10.5L12 7M1.25 11V13.25A1.5 1.5 0 0 0 2.75 14.75H13.25A1.5 1.5 0 0 0 14.75 13.25V11" /></g>"##,
    ),
    (
        "actions",
        "go-top",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.25 1.25H13.75M8 14.75V5.5M3.75 8.75L8 5L12.25 8.75" /></g>"##,
    ),
    (
        "actions",
        "pan-start",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M10.25 3.5L5.75 8L10.25 12.5" /></g>"##,
    ),
    (
        "actions",
        "pan-end",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5.75 3.5L10.25 8L5.75 12.5" /></g>"##,
    ),
    (
        "actions",
        "list-drag-handle",
        r##"<circle cx="5.5" cy="3" r="1" fill="#2e3436" /><circle cx="10.5" cy="3" r="1" fill="#2e3436" /><circle cx="5.5" cy="8" r="1" fill="#2e3436" /><circle cx="10.5" cy="8" r="1" fill="#2e3436" /><circle cx="5.5" cy="13" r="1" fill="#2e3436" /><circle cx="10.5" cy="13" r="1" fill="#2e3436" />"##,
    ),
    (
        "actions",
        "open-menu",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.25 2.25H14.75M1.25 7.75H14.75M1.25 13.25H14.75" /></g>"##,
    ),
    (
        "actions",
        "view-more",
        r##"<circle cx="8" cy="2.5" r="1.25" fill="#2e3436" /><circle cx="8" cy="8" r="1.25" fill="#2e3436" /><circle cx="8" cy="13.5" r="1.25" fill="#2e3436" />"##,
    ),
    (
        "actions",
        "view-more-horizontal",
        r##"<circle cx="2.5" cy="8" r="1.15" fill="#2e3436" /><circle cx="8" cy="8" r="1.15" fill="#2e3436" /><circle cx="13.5" cy="8" r="1.15" fill="#2e3436" />"##,
    ),
    (
        "actions",
        "view-app-grid",
        r##"<rect x="0.875" y="0.875" width="3" height="3" rx=".6" fill="#2e3436" /><rect x="6.5" y="0.875" width="3" height="3" rx=".6" fill="#2e3436" /><rect x="12.125" y="0.875" width="3" height="3" rx=".6" fill="#2e3436" /><rect x="0.875" y="6.5" width="3" height="3" rx=".6" fill="#2e3436" /><rect x="6.5" y="6.5" width="3" height="3" rx=".6" fill="#2e3436" /><rect x="12.125" y="6.5" width="3" height="3" rx=".6" fill="#2e3436" /><rect x="0.875" y="12.125" width="3" height="3" rx=".6" fill="#2e3436" /><rect x="6.5" y="12.125" width="3" height="3" rx=".6" fill="#2e3436" /><rect x="12.125" y="12.125" width="3" height="3" rx=".6" fill="#2e3436" />"##,
    ),
    (
        "actions",
        "view-grid",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.188 1.25L4.688 1.25C6.062 1.25 6.25 1.812 6.25 3.188L6.25 4.688C6.25 6.062 6.062 6.25 4.688 6.25L3.188 6.25C1.812 6.25 1.25 6.062 1.25 4.688L1.25 3.188C1.25 1.812 1.812 1.25 3.188 1.25Z" /><path d="M11.312 1.25L12.812 1.25C14.188 1.25 14.75 1.812 14.75 3.188L14.75 4.688C14.75 6.062 14.188 6.25 12.812 6.25L11.312 6.25C9.938 6.25 9.75 6.062 9.75 4.688L9.75 3.188C9.75 1.812 9.938 1.25 11.312 1.25Z" /><path d="M3.188 9.75L4.688 9.75C6.062 9.75 6.25 9.938 6.25 11.312L6.25 12.812C6.25 14.188 6.062 14.75 4.688 14.75L3.188 14.75C1.812 14.75 1.25 14.188 1.25 12.812L1.25 11.312C1.25 9.938 1.812 9.75 3.188 9.75Z" /><path d="M11.312 9.75L12.812 9.75C14.188 9.75 14.75 9.938 14.75 11.312L14.75 12.812C14.75 14.188 14.188 14.75 12.812 14.75L11.312 14.75C9.938 14.75 9.75 14.188 9.75 12.812L9.75 11.312C9.75 9.938 9.938 9.75 11.312 9.75Z" /></g>"##,
    ),
    (
        "actions",
        "view-list-bullet",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M6 2.25H14.75M6 7.75H14.75M6 13.25H14.75" /></g><circle cx="2.25" cy="2.25" r="1" fill="#2e3436" /><circle cx="2.25" cy="7.75" r="1" fill="#2e3436" /><circle cx="2.25" cy="13.25" r="1" fill="#2e3436" />"##,
    ),
    (
        "actions",
        "view-list",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.25 2.5H14.75M1.25 8H14.75M1.25 13.5H14.75" /></g>"##,
    ),
    (
        "actions",
        "view-paged",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4.486 1.5L11.514 1.5C13.344 1.5 13.75 1.819 13.75 3.649L13.75 12.351C13.75 14.181 13.344 14.5 11.514 14.5L4.486 14.5C2.656 14.5 2.25 14.181 2.25 12.351L2.25 3.649C2.25 1.819 2.656 1.5 4.486 1.5Z" /><path d="M5 5H11M5 8.5H11M5 12H8.5" /></g>"##,
    ),
    (
        "actions",
        "view-dual",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.762 2.75L5.678 2.75C6.866 2.75 7.25 3.194 7.25 4.382L7.25 11.618C7.25 12.806 6.866 13.25 5.678 13.25L2.762 13.25C1.574 13.25 1.25 12.806 1.25 11.618L1.25 4.382C1.25 3.194 1.574 2.75 2.762 2.75Z" /><path d="M10.322 2.75L13.238 2.75C14.426 2.75 14.75 3.194 14.75 4.382L14.75 11.618C14.75 12.806 14.426 13.25 13.238 13.25L10.322 13.25C9.134 13.25 8.75 12.806 8.75 11.618L8.75 4.382C8.75 3.194 9.134 2.75 10.322 2.75Z" /></g>"##,
    ),
    (
        "actions",
        "view-fullscreen",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.25 5.5V2.75A1.5 1.5 0 0 1 2.75 1.25H5.5M10.5 1.25H13.25A1.5 1.5 0 0 1 14.75 2.75V5.5M14.75 10.5V13.25A1.5 1.5 0 0 1 13.25 14.75H10.5M5.5 14.75H2.75A1.5 1.5 0 0 1 1.25 13.25V10.5" /></g>"##,
    ),
    (
        "actions",
        "view-refresh",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M14.25 8.25A6.272 6.272 0 1 1 12.432 3.866" /><path d="M12.25 1.25V4H10" /></g>"##,
    ),
    (
        "actions",
        "view-pin",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5 1.25H11M6 1.25V6L3.5 9.75H12.5L10 6V1.25M8 9.75V14.75" /></g>"##,
    ),
    (
        "actions",
        "view-reveal",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.25 8S3.5 3 8 3S14.75 8 14.75 8S12.5 13 8 13S1.25 8 1.25 8Z" /><circle cx="8" cy="8" r="2" /></g>"##,
    ),
    (
        "actions",
        "view-conceal",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.25 4.75C3.25 7.5 5.25 8.75 8 8.75S12.75 7.5 14.75 4.75" /><path d="M8 8.75V11.5M4.009 7.883L2.5 10M11.991 7.883L13.5 10" /></g>"##,
    ),
    (
        "actions",
        "zoom-fit-best",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.25 5.5V2.75A1.5 1.5 0 0 1 2.75 1.25H5.5M10.5 1.25H13.25A1.5 1.5 0 0 1 14.75 2.75V5.5M14.75 10.5V13.25A1.5 1.5 0 0 1 13.25 14.75H10.5M5.5 14.75H2.75A1.5 1.5 0 0 1 1.25 13.25V10.5" /><path d="M6.5 5.25L9.5 5.25C10.525 5.25 10.75 5.475 10.75 6.5L10.75 9.5C10.75 10.525 10.525 10.75 9.5 10.75L6.5 10.75C5.475 10.75 5.25 10.525 5.25 9.5L5.25 6.5C5.25 5.475 5.475 5.25 6.5 5.25Z" /></g>"##,
    ),
    (
        "actions",
        "sidebar-show",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.518 2.25L12.482 2.25C14.253 2.25 14.75 2.827 14.75 4.598L14.75 11.402C14.75 13.173 14.253 13.75 12.482 13.75L3.518 13.75C1.747 13.75 1.25 13.173 1.25 11.402L1.25 4.598C1.25 2.827 1.747 2.25 3.518 2.25Z" /><path d="M5.75 2.25V13.75" /></g>"##,
    ),
    (
        "actions",
        "sidebar-show-right",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.518 2.25L12.482 2.25C14.253 2.25 14.75 2.827 14.75 4.598L14.75 11.402C14.75 13.173 14.253 13.75 12.482 13.75L3.518 13.75C1.747 13.75 1.25 13.173 1.25 11.402L1.25 4.598C1.25 2.827 1.747 2.25 3.518 2.25Z" /><path d="M10.25 2.25V13.75" /></g>"##,
    ),
    (
        "actions",
        "focus-windows",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.518 2.25L12.482 2.25C14.253 2.25 14.75 2.827 14.75 4.598L14.75 11.402C14.75 13.173 14.253 13.75 12.482 13.75L3.518 13.75C1.747 13.75 1.25 13.173 1.25 11.402L1.25 4.598C1.25 2.827 1.747 2.25 3.518 2.25Z" /><path d="M5.894 5.75L10.106 5.75C10.992 5.75 11 5.818 11 6.704L11 9.296C11 10.182 10.992 10.25 10.106 10.25L5.894 10.25C5.008 10.25 5 10.182 5 9.296L5 6.704C5 5.818 5.008 5.75 5.894 5.75Z" /></g>"##,
    ),
    (
        "actions",
        "format-indent-more",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.25 1.25H14.75M7.5 5.75H14.75M7.5 10.25H14.75M1.25 14.75H14.75M1.25 5.5L4 8L1.25 10.5" /></g>"##,
    ),
    (
        "actions",
        "format-justify-center",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.25 1.25H14.75M3.75 5.75H12.25M1.25 10.25H14.75M3.75 14.75H12.25" /></g>"##,
    ),
    (
        "actions",
        "system-run",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M13.065 6.702L14.719 6.933L14.719 9.067L13.065 9.298L12.5 10.669L13.505 11.998L11.998 13.505L10.669 12.5L9.298 13.065L9.067 14.719L6.933 14.719L6.702 13.065L5.331 12.5L4.002 13.505L2.495 11.998L3.5 10.669L2.935 9.298L1.281 9.067L1.281 6.933L2.935 6.702L3.5 5.331L2.495 4.002L4.002 2.495L5.331 3.5L6.702 2.935L6.933 1.281L9.067 1.281L9.298 2.935L10.669 3.5L11.998 2.495L13.505 4.002L12.5 5.331Z" /><circle cx="8" cy="8" r="2" /></g>"##,
    ),
    (
        "actions",
        "system-lock-screen",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4.5 7.25L11.5 7.25C13.13 7.25 13.75 7.566 13.75 9L13.75 12.5C13.75 14.304 13.13 14.75 11.5 14.75L4.5 14.75C2.87 14.75 2.25 14.304 2.25 12.5L2.25 9C2.25 7.566 2.87 7.25 4.5 7.25Z" /><path d="M4.75 7.25V4.5A3.228 3.228 0 0 1 11.25 4.5V7.25" /></g>"##,
    ),
    (
        "actions",
        "system-log-out",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5.75 1.25H2.75A1.5 1.5 0 0 0 1.25 2.75V13.25A1.5 1.5 0 0 0 2.75 14.75H5.75M6.25 8H14.75M11 4.75L14.75 8L11 11.25" /></g>"##,
    ),
    (
        "actions",
        "system-reboot",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.75 8.25A6.272 6.272 0 1 0 3.568 3.866" /><path d="M3.75 1.25V4H6" /></g>"##,
    ),
    (
        "actions",
        "system-shutdown",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M8 1.5V7.5M4.197 3.75A5.593 5.593 0 1 0 11.803 3.75" /></g>"##,
    ),
    (
        "actions",
        "user-bookmarks",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.25 1.25H12.75V14.75L8 11.25L3.25 14.75Z" /></g>"##,
    ),
    (
        "actions",
        "media-playback-start",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4 2.25V13.75L13.5 8Z" /></g>"##,
    ),
    (
        "actions",
        "media-playback-pause",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4.75 2.5V13.5M11.25 2.5V13.5" /></g>"##,
    ),
    (
        "actions",
        "media-playback-stop",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5.312 2.75L10.688 2.75C12.737 2.75 13.25 3.263 13.25 5.312L13.25 10.688C13.25 12.737 12.737 13.25 10.688 13.25L5.312 13.25C3.263 13.25 2.75 12.737 2.75 10.688L2.75 5.312C2.75 3.263 3.263 2.75 5.312 2.75Z" /></g>"##,
    ),
    (
        "actions",
        "media-record",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="5.5" /></g><circle cx="8" cy="8" r="2.25" fill="#2e3436" />"##,
    ),
    (
        "actions",
        "media-skip-forward",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.25 2.75V13.25L10.25 8ZM13.75 2.75V13.25" /></g>"##,
    ),
    (
        "actions",
        "media-skip-backward",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M13.75 2.75V13.25L5.75 8ZM2.25 2.75V13.25" /></g>"##,
    ),
    (
        "actions",
        "media-playlist-repeat",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.75 7.5V5.75A2.5 2 0 0 1 4.25 3.75H14.25M11.75 1.25L14.25 3.75L11.75 5.75M14.25 8.5V10.25A2.5 2 0 0 1 11.75 12.25H1.75M4.25 14.75L1.75 12.25L4.25 10.25" /></g>"##,
    ),
    (
        "actions",
        "media-playlist-repeat-song",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.75 7.5V5.75A2.5 2 0 0 1 4.25 3.75H14.25M11.75 1.25L14.25 3.75L11.75 5.75M14.25 8.5V10.25A2.5 2 0 0 1 11.75 12.25H1.75M4.25 14.75L1.75 12.25L4.25 10.25" /><path d="M7.25 7.5L8.25 6.75V9.25" /></g>"##,
    ),
    (
        "actions",
        "media-playlist-shuffle",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.25 3.25H3.25C7.75 3.25 8.25 12.75 12.75 12.75H14.75M1.25 12.75H3.25C4.438 12.75 5.312 12.125 6 11.188M10 4.812C10.688 3.875 11.562 3.25 12.75 3.25H14.75M12.75 1.25L14.75 3.25L12.75 5.25M12.75 10.75L14.75 12.75L12.75 14.75" /></g>"##,
    ),
    (
        "actions",
        "call-start",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4 1.25C2.75 1.25 2 2 2 3C2 9.75 6.25 14 13 14C14 14 14.75 13.25 14.75 12V10.25L11.5 9L10.5 10.75A7.865 7.865 0 0 1 6.25 7L8 5.5L7.25 2.25Z" /></g>"##,
    ),
    (
        "actions",
        "call-stop",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.25 10.25C5 6 11 6 14.75 10.25L14 12.25L10.75 11.75L10.25 10.25A6.457 6.457 0 0 0 5.75 10.25L5.25 11.75L2 12.25Z" /></g>"##,
    ),
    (
        "actions",
        "input-dialpad",
        r##"<circle cx="3.5" cy="2" r="1.0" fill="#2e3436" /><circle cx="8" cy="2" r="1.0" fill="#2e3436" /><circle cx="12.5" cy="2" r="1.0" fill="#2e3436" /><circle cx="3.5" cy="5.75" r="1.0" fill="#2e3436" /><circle cx="8" cy="5.75" r="1.0" fill="#2e3436" /><circle cx="12.5" cy="5.75" r="1.0" fill="#2e3436" /><circle cx="3.5" cy="10" r="1.0" fill="#2e3436" /><circle cx="8" cy="10" r="1.0" fill="#2e3436" /><circle cx="12.5" cy="10" r="1.0" fill="#2e3436" /><circle cx="8" cy="13.75" r="1.0" fill="#2e3436" />"##,
    ),
    (
        "actions",
        "insert-link",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M6.25 9.75L9.75 6.25M4.75 6.25L2.5 8.5A3.125 3.125 0 0 0 7 13L8.75 10.75M11.25 9.75L13.5 7.5A3.125 3.125 0 0 0 9 3L7.25 5.25" /></g>"##,
    ),
    (
        "actions",
        "insert-text",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.5 2H13.5M8 2V14M5.25 14H10.75" /></g>"##,
    ),
    (
        "actions",
        "send-to",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.25 8L14.75 1.5L11.75 14.5L7.75 10.5L3.75 8ZM14.75 1.5L7.75 10.5" /></g>"##,
    ),
    (
        "actions",
        "camera-switch",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.25 5.75A1.5 2 0 0 1 2.75 3.75H4.25L5.75 2.25H10.25L11.75 3.75H13.25A1.5 2 0 0 1 14.75 5.75V12.25A1.5 1.5 0 0 1 13.25 13.75H2.75A1.5 1.5 0 0 1 1.25 12.25Z" /></g><g fill="none" stroke="#2e3436" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round"><path d="M5.5 7.75A3 2.5 0 0 1 10.5 7.75M9.25 7.75H10.5V6.5M10.5 9.75A3 2.5 0 0 1 5.5 9.75M6.75 9.75H5.5V11" /></g>"##,
    ),
    (
        "actions",
        "external-link",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M7.25 3.25H3.5A1.75 1.75 0 0 0 1.75 5V12.5A1.75 1.75 0 0 0 3.5 14.25H11A1.75 1.75 0 0 0 12.75 12.5V8.75" /><path d="M8.25 7.75L14.25 1.75M10.25 1.75H14.25V5.75" /></g>"##,
    ),
    (
        "status",
        "audio-volume-muted",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.25 6.25V9.75H3.75L6.5 12.5V3.5L3.75 6.25Z" /><path d="M9.5 5.75A3.146 3.146 0 0 1 9.5 10.25" /><path d="M12.25 3.75A6.03 6.03 0 0 1 12.25 12.25" /></g><g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path id="slash" d="M2.25 1.75l11.5 12.5"/></g>"##,
    ),
    (
        "status",
        "audio-volume-low",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.25 6.25V9.75H3.75L6.5 12.5V3.5L3.75 6.25Z" /></g><g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" opacity=".3"><path d="M9.5 5.75A3.146 3.146 0 0 1 9.5 10.25" /><path d="M12.25 3.75A6.03 6.03 0 0 1 12.25 12.25" /></g>"##,
    ),
    (
        "status",
        "audio-volume-medium",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.25 6.25V9.75H3.75L6.5 12.5V3.5L3.75 6.25Z" /><path d="M9.5 5.75A3.146 3.146 0 0 1 9.5 10.25" /></g><g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" opacity=".3"><path d="M12.25 3.75A6.03 6.03 0 0 1 12.25 12.25" /></g>"##,
    ),
    (
        "status",
        "audio-volume-high",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.25 6.25V9.75H3.75L6.5 12.5V3.5L3.75 6.25Z" /><path d="M9.5 5.75A3.146 3.146 0 0 1 9.5 10.25" /><path d="M12.25 3.75A6.03 6.03 0 0 1 12.25 12.25" /></g>"##,
    ),
    (
        "status",
        "microphone-disabled",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><rect x="6.25" y="1.25" width="3.5" height="7.5" rx="1.89" /><path d="M3.25 7.5A4.59 4.59 0 0 0 12.75 7.5M8 12.25V14.75" /></g><g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path id="slash" d="M2.25 1.75l11.5 12.5"/></g>"##,
    ),
    (
        "status",
        "camera-disabled",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.25 5.75A1.5 2 0 0 1 2.75 3.75H4.25L5.75 2.25H10.25L11.75 3.75H13.25A1.5 2 0 0 1 14.75 5.75V12.25A1.5 1.5 0 0 1 13.25 13.75H2.75A1.5 1.5 0 0 1 1.25 12.25Z" /><circle cx="8" cy="8.5" r="2.25" /></g><g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path id="slash" d="M2.25 1.75l11.5 12.5"/></g>"##,
    ),
    (
        "status",
        "camera-flash",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M9.25 1.25L3.25 9H8L6.75 14.75L12.75 7H8Z" /></g>"##,
    ),
    (
        "status",
        "camera-flash-auto",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M7.5 1.25L2 8.75H6.25L5.25 14.75L10.75 7.25H6.5Z" /></g><g fill="none" stroke="#2e3436" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round"><path d="M10.75 14.5L12.5 10L14.25 14.5M11.25 13.25H13.75" /></g>"##,
    ),
    (
        "status",
        "camera-flash-off",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M9.25 1.25L3.25 9H8L6.75 14.75L12.75 7H8Z" /></g><g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path id="slash" d="M2.25 1.75l11.5 12.5"/></g>"##,
    ),
    (
        "status",
        "bluetooth",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4.75 4.25L11.25 11.25L8 14.5V1.5L11.25 4.75L4.75 11.75" /></g>"##,
    ),
    (
        "status",
        "bluetooth-active",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4.75 4.25L11.25 11.25L8 14.5V1.5L11.25 4.75L4.75 11.75" /></g><circle cx="2.25" cy="8" r="0.9" fill="#2e3436" /><circle cx="13.75" cy="8" r="0.9" fill="#2e3436" />"##,
    ),
    (
        "status",
        "bluetooth-disabled",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4.75 4.25L11.25 11.25L8 14.5V1.5L11.25 4.75L4.75 11.75" /></g><g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path id="slash" d="M2.25 1.75l11.5 12.5"/></g>"##,
    ),
    (
        "status",
        "network-wireless",
        r##"<circle cx="8" cy="13.75" r="1.05" fill="#2e3436" /><g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5.894 11.294A3.24 3.24 0 0 1 10.106 11.294" /><path d="M3.572 8.702A6.48 6.48 0 0 1 12.428 8.702" /><path d="M1.25 6.25A9.72 9.72 0 0 1 14.75 6.25" /></g>"##,
    ),
    (
        "status",
        "network-wireless-signal-excellent",
        r##"<circle cx="8" cy="13.75" r="1.05" fill="#2e3436" /><g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5.894 11.294A3.24 3.24 0 0 1 10.106 11.294" /><path d="M3.572 8.702A6.48 6.48 0 0 1 12.428 8.702" /><path d="M1.25 6.25A9.72 9.72 0 0 1 14.75 6.25" /></g>"##,
    ),
    (
        "status",
        "network-wireless-signal-good",
        r##"<circle cx="8" cy="13.75" r="1.05" fill="#2e3436" /><g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5.894 11.294A3.24 3.24 0 0 1 10.106 11.294" /><path d="M3.572 8.702A6.48 6.48 0 0 1 12.428 8.702" /></g><g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" opacity=".3"><path d="M1.25 6.25A9.72 9.72 0 0 1 14.75 6.25" /></g>"##,
    ),
    (
        "status",
        "network-wireless-signal-ok",
        r##"<circle cx="8" cy="13.75" r="1.05" fill="#2e3436" /><g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5.894 11.294A3.24 3.24 0 0 1 10.106 11.294" /></g><g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" opacity=".3"><path d="M3.572 8.702A6.48 6.48 0 0 1 12.428 8.702" /><path d="M1.25 6.25A9.72 9.72 0 0 1 14.75 6.25" /></g>"##,
    ),
    (
        "status",
        "network-wireless-signal-weak",
        r##"<circle cx="8" cy="13.75" r="1.05" fill="#2e3436" /><g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" opacity=".3"><path d="M5.894 11.294A3.24 3.24 0 0 1 10.106 11.294" /><path d="M3.572 8.702A6.48 6.48 0 0 1 12.428 8.702" /><path d="M1.25 6.25A9.72 9.72 0 0 1 14.75 6.25" /></g>"##,
    ),
    (
        "status",
        "network-wireless-signal-none",
        r##"<circle cx="8" cy="13.75" r="1.05" fill="#2e3436" opacity=".3" /><g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" opacity=".3"><path d="M5.894 11.294A3.24 3.24 0 0 1 10.106 11.294" /><path d="M3.572 8.702A6.48 6.48 0 0 1 12.428 8.702" /><path d="M1.25 6.25A9.72 9.72 0 0 1 14.75 6.25" /></g>"##,
    ),
    (
        "status",
        "network-wireless-offline",
        r##"<circle cx="8" cy="13.75" r="1.05" fill="#2e3436" /><g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5.894 11.294A3.24 3.24 0 0 1 10.106 11.294" /><path d="M3.572 8.702A6.48 6.48 0 0 1 12.428 8.702" /><path d="M1.25 6.25A9.72 9.72 0 0 1 14.75 6.25" /></g><g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path id="slash" d="M2.25 1.75l11.5 12.5"/></g>"##,
    ),
    (
        "status",
        "network-wireless-disabled",
        r##"<circle cx="8" cy="13.75" r="1.05" fill="#2e3436" /><g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5.894 11.294A3.24 3.24 0 0 1 10.106 11.294" /><path d="M3.572 8.702A6.48 6.48 0 0 1 12.428 8.702" /><path d="M1.25 6.25A9.72 9.72 0 0 1 14.75 6.25" /></g><g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path id="slash" d="M2.25 1.75l11.5 12.5"/></g>"##,
    ),
    (
        "status",
        "network-wireless-encrypted",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.25 4.25A9.72 9.72 0 0 1 14.75 4.25M3.572 7.082A6.48 6.48 0 0 1 12.428 7.082" /><path d="M6.974 10.25L9.026 10.25C9.912 10.25 10 10.678 10 11.564L10 12.536C10 13.422 9.912 13.75 9.026 13.75L6.974 13.75C6.088 13.75 6 13.422 6 12.536L6 11.564C6 10.678 6.088 10.25 6.974 10.25Z" /><path d="M6.75 10.25V9.5A1.35 1.35 0 0 1 9.25 9.5V10.25" /></g>"##,
    ),
    (
        "status",
        "network-cellular-signal-excellent",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.25 14.75V12.25" /><path d="M5.746 14.75V8.75" /><path d="M10.254 14.75V5.25" /><path d="M14.75 14.75V1.75" /></g>"##,
    ),
    (
        "status",
        "network-cellular-signal-good",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.25 14.75V12.25" /><path d="M5.746 14.75V8.75" /><path d="M10.254 14.75V5.25" /></g><g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" opacity=".3"><path d="M14.75 14.75V1.75" /></g>"##,
    ),
    (
        "status",
        "network-cellular-signal-ok",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.25 14.75V12.25" /><path d="M5.746 14.75V8.75" /></g><g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" opacity=".3"><path d="M10.254 14.75V5.25" /><path d="M14.75 14.75V1.75" /></g>"##,
    ),
    (
        "status",
        "network-cellular-signal-weak",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.25 14.75V12.25" /></g><g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" opacity=".3"><path d="M5.746 14.75V8.75" /><path d="M10.254 14.75V5.25" /><path d="M14.75 14.75V1.75" /></g>"##,
    ),
    (
        "status",
        "network-cellular-signal-none",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" opacity=".3"><path d="M1.25 14.75V12.25" /><path d="M5.746 14.75V8.75" /><path d="M10.254 14.75V5.25" /><path d="M14.75 14.75V1.75" /></g>"##,
    ),
    (
        "status",
        "network-cellular-connected",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.25 14.75V12.25" /><path d="M5.746 14.75V8.75" /><path d="M10.254 14.75V5.25" /><path d="M14.75 14.75V1.75" /></g>"##,
    ),
    (
        "status",
        "network-cellular-offline",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.25 14.75V12.25" /><path d="M5.746 14.75V8.75" /><path d="M10.254 14.75V5.25" /><path d="M14.75 14.75V1.75" /></g><g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path id="slash" d="M2.25 1.75l11.5 12.5"/></g>"##,
    ),
    (
        "status",
        "network-cellular-disabled",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.25 14.75V12.25" /><path d="M5.746 14.75V8.75" /><path d="M10.254 14.75V5.25" /><path d="M14.75 14.75V1.75" /></g><g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path id="slash" d="M2.25 1.75l11.5 12.5"/></g>"##,
    ),
    (
        "status",
        "network-wired",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M6.704 1.25L9.296 1.25C10.182 1.25 10.25 1.498 10.25 2.384L10.25 3.896C10.25 4.782 10.182 5.25 9.296 5.25L6.704 5.25C5.818 5.25 5.75 4.782 5.75 3.896L5.75 2.384C5.75 1.498 5.818 1.25 6.704 1.25Z" /><path d="M2.384 10.75L4.976 10.75C5.862 10.75 6.25 11.218 6.25 12.104L6.25 13.616C6.25 14.502 5.862 14.75 4.976 14.75L2.384 14.75C1.498 14.75 1.25 14.502 1.25 13.616L1.25 12.104C1.25 11.218 1.498 10.75 2.384 10.75Z" /><path d="M11.024 10.75L13.616 10.75C14.502 10.75 14.75 11.218 14.75 12.104L14.75 13.616C14.75 14.502 14.502 14.75 13.616 14.75L11.024 14.75C10.138 14.75 9.75 14.502 9.75 13.616L9.75 12.104C9.75 11.218 10.138 10.75 11.024 10.75Z" /><path d="M8 5.25V8M3.5 10.75V8H12.5V10.75" /></g>"##,
    ),
    (
        "status",
        "network-wired-disconnected",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M6.704 1.25L9.296 1.25C10.182 1.25 10.25 1.498 10.25 2.384L10.25 3.896C10.25 4.782 10.182 5.25 9.296 5.25L6.704 5.25C5.818 5.25 5.75 4.782 5.75 3.896L5.75 2.384C5.75 1.498 5.818 1.25 6.704 1.25Z" /><path d="M2.384 10.75L4.976 10.75C5.862 10.75 6.25 11.218 6.25 12.104L6.25 13.616C6.25 14.502 5.862 14.75 4.976 14.75L2.384 14.75C1.498 14.75 1.25 14.502 1.25 13.616L1.25 12.104C1.25 11.218 1.498 10.75 2.384 10.75Z" /><path d="M11.024 10.75L13.616 10.75C14.502 10.75 14.75 11.218 14.75 12.104L14.75 13.616C14.75 14.502 14.502 14.75 13.616 14.75L11.024 14.75C10.138 14.75 9.75 14.502 9.75 13.616L9.75 12.104C9.75 11.218 10.138 10.75 11.024 10.75Z" /><path d="M8 5.25V8M3.5 10.75V8H12.5V10.75" /></g><g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path id="slash" d="M2.25 1.75l11.5 12.5"/></g>"##,
    ),
    (
        "status",
        "network-transmit",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4.75 14V2.75M1.25 5.75L4.75 2.75L7.75 5.75M11.25 2V13.25M8.25 10.25L11.25 13.25L14.75 10.25" /></g>"##,
    ),
    (
        "status",
        "network-vpn",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M8 1.25L13.5 3V7.75C13.5 10.75 11.132 13.238 8 14.75C4.868 13.238 2.5 10.75 2.5 7.75V3Z" /><circle cx="8" cy="7" r="1.25" /><path d="M8 8.25V10.5" /></g>"##,
    ),
    (
        "status",
        "network-workgroup",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M6.704 1.25L9.296 1.25C10.182 1.25 10.25 1.498 10.25 2.384L10.25 3.896C10.25 4.782 10.182 5.25 9.296 5.25L6.704 5.25C5.818 5.25 5.75 4.782 5.75 3.896L5.75 2.384C5.75 1.498 5.818 1.25 6.704 1.25Z" /><path d="M2.384 10.75L4.976 10.75C5.862 10.75 6.25 11.218 6.25 12.104L6.25 13.616C6.25 14.502 5.862 14.75 4.976 14.75L2.384 14.75C1.498 14.75 1.25 14.502 1.25 13.616L1.25 12.104C1.25 11.218 1.498 10.75 2.384 10.75Z" /><path d="M11.024 10.75L13.616 10.75C14.502 10.75 14.75 11.218 14.75 12.104L14.75 13.616C14.75 14.502 14.502 14.75 13.616 14.75L11.024 14.75C10.138 14.75 9.75 14.502 9.75 13.616L9.75 12.104C9.75 11.218 10.138 10.75 11.024 10.75Z" /><path d="M8 5.25V8M3.5 10.75V8H12.5V10.75" /></g>"##,
    ),
    (
        "status",
        "airplane-mode",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M8 1.25C8.773 1.25 9.25 2 9.25 3V6.5L14.25 9.25V11.25L9.25 9.5V12.25L11.25 13.359V14.25L8 13.75L4.75 14.25V13.359L6.75 12.25V9.5L1.75 11.25V9.25L6.75 6.5V3C6.75 2 7.226 1.25 8 1.25Z" /></g>"##,
    ),
    (
        "status",
        "night-light",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M14.25 10.25A6.592 6.592 0 0 1 5.75 1.75A6.592 6.592 0 1 0 14.25 10.25Z" /></g><path d="M13 0.75L13.333 1.768L14.5 2.25L13.333 2.846L13 4.25L12.255 2.846L11 2.25L12.255 1.768Z" fill="#2e3436" />"##,
    ),
    (
        "status",
        "weather-clear",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="2.5" /><path d="M13.75 8L14.75 8" /><path d="M12.007 12.007L12.774 12.774" /><path d="M8 13.75L8 14.75" /><path d="M3.993 12.007L3.226 12.774" /><path d="M2.25 8L1.25 8" /><path d="M3.993 3.993L3.226 3.226" /><path d="M8 2.25L8 1.25" /><path d="M12.007 3.993L12.774 3.226" /></g>"##,
    ),
    (
        "status",
        "weather-clear-night",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M14.75 10.25A6.875 6.875 0 0 1 5.75 1.25A6.875 6.875 0 1 0 14.75 10.25Z" /></g>"##,
    ),
    (
        "status",
        "weather-few-clouds",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.75 7.326A3.484 3.484 0 1 1 9.011 5" /><path d="M4.5 14H12.25A2.809 2.809 0 0 0 12.608 8.596A3.821 3.821 0 0 0 5.359 8.674A2.753 2.753 0 0 0 4.5 14Z" /></g>"##,
    ),
    (
        "status",
        "weather-fog",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.75 3.25H14.75M1.25 7.75H12.25M3.75 12.25H14.75" /></g>"##,
    ),
    (
        "status",
        "notifications-disabled",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 9.75V6.75A4.456 4.456 0 0 1 12.5 6.75V9.75L13.75 11.75H2.25ZM6.5 14.75H9.5" /></g><g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path id="slash" d="M2.25 1.75l11.5 12.5"/></g>"##,
    ),
    (
        "status",
        "rotation-allowed",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2 5.75A6.385 6.385 0 0 1 13.595 4.75M14 10.25A6.385 6.385 0 0 1 2.405 11.25" /><path d="M13.595 1.5V4.75H10.25M2.405 14.5V11.25H5.75" /></g>"##,
    ),
    (
        "status",
        "rotation-locked",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.971 6.557A6.029 6.029 0 0 1 13.256 4.5M14.029 9.443A6.029 6.029 0 0 1 2.744 11.5" /><path d="M13.256 2.126V4.5H10.989M2.744 13.874V11.5H5.011" /><path d="M6.866 7.5V6.75A1.134 1.134 0 0 1 9.134 6.75V7.5" /></g><path d="M6.763 7.25L9.237 7.25C9.886 7.25 10 7.402 10 8.052L10 9.237C10 9.886 9.886 10 9.237 10L6.763 10C6.114 10 6 9.886 6 9.237L6 8.052C6 7.402 6.114 7.25 6.763 7.25Z" fill="#2e3436" />"##,
    ),
    (
        "status",
        "image-missing",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.48 3.25L12.52 3.25C13.811 3.25 14.25 3.363 14.25 4.654L14.25 11.346C14.25 12.637 13.811 12.75 12.52 12.75L3.48 12.75C2.189 12.75 1.75 12.637 1.75 11.346L1.75 4.654C1.75 3.363 2.189 3.25 3.48 3.25Z" /><path d="M1.75 11L5.25 7.5L7.75 10" /><path d="M1.25 1.25L14.75 14.75" /></g>"##,
    ),
    (
        "status",
        "dialog-information",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="6.75" /><path d="M8 7.75V11.5" /></g><circle cx="8" cy="4.5" r="0.85" fill="#2e3436" />"##,
    ),
    (
        "status",
        "dialog-warning",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M8 1.25L14.75 14.75H1.25Z" /><path d="M8 7.25V9.25" /></g><circle cx="8" cy="12.25" r="0.75" fill="#2e3436" />"##,
    ),
    (
        "status",
        "dialog-error",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="6.75" /><path d="M5.535 5.535L10.465 10.465M10.465 5.535L5.535 10.465" /></g>"##,
    ),
    (
        "status",
        "caps-lock",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M8 1.25L14 7.5H10.75V11.25H5.25V7.5H2ZM5.25 14.5H10.75" /></g>"##,
    ),
    (
        "status",
        "changes-prevent",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4.5 7.25L11.5 7.25C13.13 7.25 13.75 7.566 13.75 9L13.75 12.5C13.75 14.304 13.13 14.75 11.5 14.75L4.5 14.75C2.87 14.75 2.25 14.304 2.25 12.5L2.25 9C2.25 7.566 2.87 7.25 4.5 7.25Z" /><path d="M4.75 7.25V4.5A3.228 3.228 0 0 1 11.25 4.5V7.25" /></g>"##,
    ),
    (
        "status",
        "changes-allow",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5 7.25L11 7.25C12.693 7.25 13.25 7.603 13.25 9L13.25 12.5C13.25 13.767 12.693 14.25 11 14.25L5 14.25C3.307 14.25 2.75 13.767 2.75 12.5L2.75 9C2.75 7.603 3.307 7.25 5 7.25Z" /><path d="M5.25 7.25V5A2.953 2.953 0 0 1 10.792 3.812" /></g>"##,
    ),
    (
        "status",
        "security-high",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M8 1.25L13.5 3V7.75C13.5 10.75 11.132 13.238 8 14.75C4.868 13.238 2.5 10.75 2.5 7.75V3Z" /><path d="M5.75 7.75L7.25 9.25L10.25 6.25" /></g>"##,
    ),
    (
        "status",
        "power-profile-performance",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.269 13.339A6.689 6.689 0 1 1 12.731 13.339" /><path d="M8 8.5L10.578 6.03" /></g><circle cx="8" cy="8.5" r="1.25" fill="#2e3436" />"##,
    ),
    (
        "status",
        "power-profile-balanced",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.269 13.339A6.689 6.689 0 1 1 12.731 13.339" /><path d="M8 8.5V5" /></g><circle cx="8" cy="8.5" r="1.25" fill="#2e3436" />"##,
    ),
    (
        "status",
        "power-profile-power-saver",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.269 13.339A6.689 6.689 0 1 1 12.731 13.339" /><path d="M8 8.5L5.422 6.03" /></g><circle cx="8" cy="8.5" r="1.25" fill="#2e3436" />"##,
    ),
    (
        "status",
        "battery-empty",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.50 3.75L10.00 3.75C11.76 3.75 12.25 4.24 12.25 6.00L12.25 10.00C12.25 11.76 11.76 12.25 10.00 12.25L3.50 12.25C1.74 12.25 1.25 11.76 1.25 10.00L1.25 6.00C1.25 4.24 1.74 3.75 3.50 3.75z"/><path d="M14.75 6.75v2.5"/></g><path d="M3.95 5.70L9.55 5.70C10.14 5.70 10.30 5.86 10.30 6.45L10.30 9.55C10.30 10.14 10.14 10.30 9.55 10.30L3.95 10.30C3.36 10.30 3.20 10.14 3.20 9.55L3.20 6.45C3.20 5.86 3.36 5.70 3.95 5.70z" fill="#2e3436" opacity=".3"/>"##,
    ),
    (
        "status",
        "battery-caution",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.50 3.75L10.00 3.75C11.76 3.75 12.25 4.24 12.25 6.00L12.25 10.00C12.25 11.76 11.76 12.25 10.00 12.25L3.50 12.25C1.74 12.25 1.25 11.76 1.25 10.00L1.25 6.00C1.25 4.24 1.74 3.75 3.50 3.75z"/><path d="M14.75 6.75v2.5"/></g><path d="M3.95 5.7H4.76V10.3H3.95A0.75 0.75 0 0 1 3.2 9.55V6.45A0.75 0.75 0 0 1 3.95 5.7Z" fill="#2e3436"/><path d="M4.76 5.7H9.55A0.75 0.75 0 0 1 10.3 6.45V9.55A0.75 0.75 0 0 1 9.55 10.3H4.76Z" fill="#2e3436" opacity=".3"/>"##,
    ),
    (
        "status",
        "battery-low",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.50 3.75L10.00 3.75C11.76 3.75 12.25 4.24 12.25 6.00L12.25 10.00C12.25 11.76 11.76 12.25 10.00 12.25L3.50 12.25C1.74 12.25 1.25 11.76 1.25 10.00L1.25 6.00C1.25 4.24 1.74 3.75 3.50 3.75z"/><path d="M14.75 6.75v2.5"/></g><path d="M3.95 5.7H5.9V10.3H3.95A0.75 0.75 0 0 1 3.2 9.55V6.45A0.75 0.75 0 0 1 3.95 5.7Z" fill="#2e3436"/><path d="M5.9 5.7H9.55A0.75 0.75 0 0 1 10.3 6.45V9.55A0.75 0.75 0 0 1 9.55 10.3H5.9Z" fill="#2e3436" opacity=".3"/>"##,
    ),
    (
        "status",
        "battery-good",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.50 3.75L10.00 3.75C11.76 3.75 12.25 4.24 12.25 6.00L12.25 10.00C12.25 11.76 11.76 12.25 10.00 12.25L3.50 12.25C1.74 12.25 1.25 11.76 1.25 10.00L1.25 6.00C1.25 4.24 1.74 3.75 3.50 3.75z"/><path d="M14.75 6.75v2.5"/></g><path d="M3.95 5.7H8.03V10.3H3.95A0.75 0.75 0 0 1 3.2 9.55V6.45A0.75 0.75 0 0 1 3.95 5.7Z" fill="#2e3436"/><path d="M8.03 5.7H9.55A0.75 0.75 0 0 1 10.3 6.45V9.55A0.75 0.75 0 0 1 9.55 10.3H8.03Z" fill="#2e3436" opacity=".3"/>"##,
    ),
    (
        "status",
        "battery-full",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.50 3.75L10.00 3.75C11.76 3.75 12.25 4.24 12.25 6.00L12.25 10.00C12.25 11.76 11.76 12.25 10.00 12.25L3.50 12.25C1.74 12.25 1.25 11.76 1.25 10.00L1.25 6.00C1.25 4.24 1.74 3.75 3.50 3.75z"/><path d="M14.75 6.75v2.5"/></g><path d="M3.95 5.70L9.55 5.70C10.14 5.70 10.30 5.86 10.30 6.45L10.30 9.55C10.30 10.14 10.14 10.30 9.55 10.30L3.95 10.30C3.36 10.30 3.20 10.14 3.20 9.55L3.20 6.45C3.20 5.86 3.36 5.70 3.95 5.70z" fill="#2e3436"/>"##,
    ),
    (
        "status",
        "display-brightness",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="2.5" /><path d="M13.75 8L14.75 8" /><path d="M12.007 12.007L12.774 12.774" /><path d="M8 13.75L8 14.75" /><path d="M3.993 12.007L3.226 12.774" /><path d="M2.25 8L1.25 8" /><path d="M3.993 3.993L3.226 3.226" /><path d="M8 2.25L8 1.25" /><path d="M12.007 3.993L12.774 3.226" /></g><path d="M8 5.5A2.7 2.7 0 0 1 8 10.5Z" fill="#2e3436" />"##,
    ),
    (
        "status",
        "mail-unread",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3 3.25L13 3.25C14.34 3.25 14.75 3.82 14.75 5.5L14.75 10.5C14.75 12.18 14.34 12.75 13 12.75L3 12.75C1.66 12.75 1.25 12.18 1.25 10.5L1.25 5.5C1.25 3.82 1.66 3.25 3 3.25Z" /><path d="M1.25 5L8 9L14.75 5" /></g>"##,
    ),
    (
        "categories",
        "preferences-desktop-appearance",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="6.75" /></g><path d="M8 3.75A4.402 4.402 0 0 1 8 12.25Z" fill="#2e3436" />"##,
    ),
    (
        "categories",
        "preferences-desktop-locale",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="6.75" /><ellipse cx="8" cy="8" rx="2.75" ry="6.75" /><path d="M1.5 7.75H14.5" /></g>"##,
    ),
    (
        "categories",
        "preferences-desktop-remote-desktop",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.762 2.25L13.238 2.25C14.426 2.25 14.75 2.654 14.75 3.842L14.75 9.998C14.75 11.186 14.426 11.75 13.238 11.75L2.762 11.75C1.574 11.75 1.25 11.186 1.25 9.998L1.25 3.842C1.25 2.654 1.574 2.25 2.762 2.25Z" /><path d="M8 11.75V13.75M5.5 13.75H10.5" /><path d="M6.25 8.75L9.75 5.25M7 5.25H9.75V8" /></g>"##,
    ),
    (
        "categories",
        "preferences-desktop-screensaver",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.762 2.25L13.238 2.25C14.426 2.25 14.75 2.654 14.75 3.842L14.75 9.998C14.75 11.186 14.426 11.75 13.238 11.75L2.762 11.75C1.574 11.75 1.25 11.186 1.25 9.998L1.25 3.842C1.25 2.654 1.574 2.25 2.762 2.25Z" /><path d="M8 11.75V13.75M5.5 13.75H10.5" /></g><g transform="translate(8 7) scale(.42) translate(-8 -8)"><path d="M13.67 9.7A5.94 5.94 0 0 1 6.11 2.14A5.94 5.94 0 1 0 13.67 9.7Z" fill="#2e3436" /></g>"##,
    ),
    (
        "categories",
        "preferences-system-notifications",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 9.75V6.75A4.456 4.456 0 0 1 12.5 6.75V9.75L13.75 11.75H2.25ZM6.5 14.75H9.5" /></g>"##,
    ),
    (
        "categories",
        "preferences-system-privacy",
        r##"<g transform="translate(1 0)"><g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4.75 8.5V3.75A1.154 1.154 0 0 1 7.25 3.75V7.25V2.75A1.154 1.154 0 0 1 9.75 2.75V7.25V3.75A1.154 1.154 0 0 1 11.75 3.75V10.25A4.5 4.5 0 0 1 7.25 14.75H6.827A4.039 4.039 0 0 1 3.5 12.75L1.692 9.615A1.269 1.269 0 0 1 3.711 8.115Z" /></g></g>"##,
    ),
    (
        "categories",
        "preferences-system",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M13.065 6.702L14.719 6.933L14.719 9.067L13.065 9.298L12.5 10.669L13.505 11.998L11.998 13.505L10.669 12.5L9.298 13.065L9.067 14.719L6.933 14.719L6.702 13.065L5.331 12.5L4.002 13.505L2.495 11.998L3.5 10.669L2.935 9.298L1.281 9.067L1.281 6.933L2.935 6.702L3.5 5.331L2.495 4.002L4.002 2.495L5.331 3.5L6.702 2.935L6.933 1.281L9.067 1.281L9.298 2.935L10.669 3.5L11.998 2.495L13.505 4.002L12.5 5.331Z" /><circle cx="8" cy="8" r="2" /></g>"##,
    ),
    (
        "categories",
        "preferences-desktop-keyboard-shortcuts",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4.938 1.25L11.062 1.25C13.8 1.25 14.75 2.2 14.75 4.938L14.75 11.062C14.75 13.8 13.8 14.75 11.062 14.75L4.938 14.75C2.2 14.75 1.25 13.8 1.25 11.062L1.25 4.938C1.25 2.2 2.2 1.25 4.938 1.25Z" /><path d="M1.25 10.75H14.75" /><path d="M5.5 7.5L8 5L10.5 7.5" /></g>"##,
    ),
    (
        "categories",
        "system-users",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="6" cy="5" r="2.25" /><path d="M1.75 14.25V13.25A4.328 4.328 0 0 1 10.25 13.25V14.25Z" /><circle cx="11.5" cy="4.25" r="1.75" /><path d="M12.481 8.611A3.819 3.819 0 0 1 14.75 12.176V13.25H12.75" /></g>"##,
    ),
    (
        "categories",
        "applications-graphics",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M14.75 1.25L8 8" /><path d="M8 8C6 7.5 4 9.125 4 11C4 12.5 3.25 13.25 1.25 13.75C4.75 14.688 8.25 13.75 8.5 10.5Z" /></g>"##,
    ),
    (
        "categories",
        "applications-engineering",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M14.75 14.75L8.25 8.25M10 2.25A4.375 4.375 0 0 0 4.75 7.5L2.25 10A1.875 1.875 0 0 0 4.688 12.5L7.188 10A4.375 4.375 0 0 0 12.5 4.688L10 7.188L7.812 5Z" /></g>"##,
    ),
    (
        "categories",
        "accessories-calculator",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5.138 1.25L10.862 1.25C12.633 1.25 13.25 1.747 13.25 3.518L13.25 12.482C13.25 14.253 12.633 14.75 10.862 14.75L5.138 14.75C3.367 14.75 2.75 14.253 2.75 12.482L2.75 3.518C2.75 1.747 3.367 1.25 5.138 1.25Z" /><path d="M5.75 4.25H10.25" /></g><circle cx="6.25" cy="8.25" r="1" fill="#2e3436" /><circle cx="9.75" cy="8.25" r="1" fill="#2e3436" /><circle cx="6.25" cy="11.75" r="1" fill="#2e3436" /><circle cx="9.75" cy="11.75" r="1" fill="#2e3436" />"##,
    ),
    (
        "emblems",
        "emblem-ok",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="6.75" /><path d="M5 8.25L7.25 10.5L11 6" /></g>"##,
    ),
    (
        "emblems",
        "emblem-system",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M13.065 6.702L14.719 6.933L14.719 9.067L13.065 9.298L12.5 10.669L13.505 11.998L11.998 13.505L10.669 12.5L9.298 13.065L9.067 14.719L6.933 14.719L6.702 13.065L5.331 12.5L4.002 13.505L2.495 11.998L3.5 10.669L2.935 9.298L1.281 9.067L1.281 6.933L2.935 6.702L3.5 5.331L2.495 4.002L4.002 2.495L5.331 3.5L6.702 2.935L6.933 1.281L9.067 1.281L9.298 2.935L10.669 3.5L11.998 2.495L13.505 4.002L12.5 5.331Z" /><circle cx="8" cy="8" r="2" /></g>"##,
    ),
    (
        "emotes",
        "face-smile",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="6.75" /><path d="M5 10.25A3.522 3.522 0 0 0 11 10.25" /></g><circle cx="5.5" cy="6" r="0.85" fill="#2e3436" /><circle cx="10.5" cy="6" r="0.85" fill="#2e3436" />"##,
    ),
    (
        "emotes",
        "emoji-people",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="6.75" /><path d="M5 10.25A3.522 3.522 0 0 0 11 10.25" /></g><circle cx="5.5" cy="6" r="0.85" fill="#2e3436" /><circle cx="10.5" cy="6" r="0.85" fill="#2e3436" />"##,
    ),
    (
        "emotes",
        "emoji-recent",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="6.75" /><path d="M8 4.25V8L10.75 10" /></g>"##,
    ),
    (
        "emotes",
        "emoji-body",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="3" r="1.5" /><path d="M2.75 7.25L8 8.25L13.25 7.25M8 8.25V11.25M8 11.25L5.75 14.75M8 11.25L10.25 14.75" /></g>"##,
    ),
    (
        "emotes",
        "emoji-nature",
        r##"<g transform="translate(0 -0.5)"><g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M8 15.25V8" /><path d="M8 10.25C8 6.5 5.5 4.25 2.25 4.25C2.25 8 4.75 10.25 8 10.25Z" /><path d="M8 8C8 4.25 10.5 1.75 13.75 1.75C13.75 5.5 11.25 8 8 8Z" /></g></g>"##,
    ),
    (
        "emotes",
        "emoji-food",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M8 4.25C7 3.336 2.25 3 2.25 7.5C2.25 11.259 4.797 14.25 6.75 14C7.25 14.068 7.5 13.844 8 13.844S8.75 14.068 9.25 14C11.203 14.25 13.75 11.259 13.75 7.5C13.75 3 9 3.336 8 4.25Z" /><path d="M8 4.25C8 3.25 8.45 2.25 9.75 1.5" /></g>"##,
    ),
    (
        "emotes",
        "emoji-travel",
        r##"<g transform="translate(0 -0.5)"><g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.25 10.75V8.5L3.75 3.75H12.25L13.75 8.5V10.75A1 1 0 0 1 12.75 11.75H3.25A1 1 0 0 1 2.25 10.75ZM2.25 8.5H13.75M3.25 11.75V13.75M12.75 11.75V13.75" /></g></g>"##,
    ),
    (
        "emotes",
        "emoji-activities",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="6.75" /><path d="M3.539 2.952C5.887 5.77 5.887 10.23 3.539 13.048M12.461 2.952C10.113 5.77 10.113 10.23 12.461 13.048" /></g>"##,
    ),
    (
        "emotes",
        "emoji-objects",
        r##"<g transform="translate(0 -0.5)"><g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5.5 15.25H10.5M5.25 12.25H10.75V10.75C12 9.472 12.75 8.1 12.75 6.25A4.862 4.862 0 0 0 3.25 6.25C3.25 8.1 4 9.472 5.25 10.75Z" /></g></g>"##,
    ),
    (
        "emotes",
        "emoji-symbols",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M8 14.25S1.25 10.23 1.25 5.5A3.522 3.522 0 0 1 8 4.25A3.522 3.522 0 0 1 14.75 5.5C14.75 10.23 8 14.25 8 14.25Z" /></g>"##,
    ),
    (
        "emotes",
        "emoji-flags",
        r##"<g transform="translate(0 -0.5)"><g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.75 15V1.75M2.75 2.25H13.5L11 5.5L13.5 8.75H2.75" /></g></g>"##,
    ),
];

/// Meridian's own names, installed in hicolor too so that any theme has them.
pub const OWN: &[(&str, &str, &str)] = &[
    (
        "status",
        "display-brightness-auto",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M13.75 8L14.75 8" /><path d="M12.007 12.007L12.774 12.774" /><path d="M8 13.75L8 14.75" /><path d="M3.993 12.007L3.226 12.774" /><path d="M2.25 8L1.25 8" /><path d="M3.993 3.993L3.226 3.226" /><path d="M8 2.25L8 1.25" /><path d="M12.007 3.993L12.774 3.226" /></g><g fill="none" stroke="#2e3436" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round"><path d="M6.25 10.25L8 5.75L9.75 10.25M6.704 8.918H9.296" /></g>"##,
    ),
    (
        "status",
        "display-hdr",
        r##"<path d="M0.5 4.5H1.75V7.369H3.25V4.5H4.5V11.5H3.25V8.631H1.75V11.5H0.5Z" fill="#2e3436" /><path d="M5.75 4.5H7.75A2 2 0 0 1 9.75 6.5V9.5A2 2 0 0 1 7.75 11.5H5.75ZM7 5.75V10.25H7.75A0.75 0.75 0 0 0 8.5 9.5V6.5A0.75 0.75 0 0 0 7.75 5.75Z" fill="#2e3436" fill-rule="evenodd" /><path d="M10.75 4.5H13.75A1.998 1.998 0 0 1 14.256 8.158L15.5 11.5H13.941L12.942 8.473H12V11.5H10.75ZM12 5.582V7.264H13.467A0.841 0.841 0 0 0 13.467 5.582Z" fill="#2e3436" fill-rule="evenodd" />"##,
    ),
    (
        "status",
        "keep-awake",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.5 7.25H11V11A3.75 3.25 0 0 1 7.25 14.25H6.25A3.75 3.25 0 0 1 2.5 11Z" /><path d="M11 8.25H11.75A1.934 1.934 0 0 1 11.75 12.25H11M5 1.25V3.75M8 1.25V3.75" /></g>"##,
    ),
    (
        "devices",
        "keyboard-floating",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3 2.25L13 2.25C14.34 2.25 14.75 2.74 14.75 4L14.75 8.5C14.75 10.02 14.34 10.25 13 10.25L3 10.25C1.66 10.25 1.25 10.02 1.25 8.5L1.25 4C1.25 2.74 1.66 2.25 3 2.25Z" /><path d="M5.25 7.75H10.75M5.5 13.75H10.5" /></g><circle cx="3.75" cy="5.25" r="0.75" fill="#2e3436" /><circle cx="6.75" cy="5.25" r="0.75" fill="#2e3436" /><circle cx="9.25" cy="5.25" r="0.75" fill="#2e3436" /><circle cx="12.25" cy="5.25" r="0.75" fill="#2e3436" />"##,
    ),
    (
        "status",
        "network-mesh",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="3.75" r="1.75" /><circle cx="3.5" cy="12" r="1.75" /><circle cx="12.5" cy="12" r="1.75" /><path d="M7.064 5.192L4.256 10.392M8.936 5.192L11.744 10.392M5.25 12H10.75" /></g>"##,
    ),
    (
        "categories",
        "preferences-desktop-multitasking",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.773 6.75L12.227 6.75C13.897 6.75 14.25 7.195 14.25 8.866L14.25 12.736C14.25 14.406 13.897 14.75 12.227 14.75L3.773 14.75C2.103 14.75 1.75 14.406 1.75 12.736L1.75 8.866C1.75 7.195 2.103 6.75 3.773 6.75Z" /><path d="M3.5 4.25H12.5M5.5 1.75H10.5" /></g>"##,
    ),
    (
        "categories",
        "screen-time",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.762 2.25L13.238 2.25C14.426 2.25 14.75 2.654 14.75 3.842L14.75 9.998C14.75 11.186 14.426 11.75 13.238 11.75L2.762 11.75C1.574 11.75 1.25 11.186 1.25 9.998L1.25 3.842C1.25 2.654 1.574 2.25 2.762 2.25Z" /><path d="M8 11.75V13.75M5.5 13.75H10.5" /><path d="M8 5.25V7L9.75 8.25" /></g>"##,
    ),
    (
        "categories",
        "system-monitor",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4.274 1.25L11.726 1.25C14.091 1.25 14.75 1.909 14.75 4.274L14.75 11.726C14.75 14.091 14.091 14.75 11.726 14.75L4.274 14.75C1.909 14.75 1.25 14.091 1.25 11.726L1.25 4.274C1.25 1.909 1.909 1.25 4.274 1.25Z" /><path d="M4 10.5L6.75 7.75L8.75 9.5L12 6" /></g>"##,
    ),
    (
        "status",
        "torch",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.25 1.25H12.75L10.5 6.25H5.5ZM5.5 6.25H10.5V13.75A1 1 0 0 1 9.5 14.75H6.5A1 1 0 0 1 5.5 13.75Z" /></g><circle cx="8" cy="9.25" r="0.75" fill="#2e3436" />"##,
    ),
];

/// The apps' own symbolic icons, installed in hicolor beside their color ones.
pub const APPS: &[(&str, &str)] = &[
    (
        "meridian",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" opacity=".3"><path d="M8 6.75A3.375 4.59 0 0 1 14.75 6.75V14" /></g><g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.25 14V6.75A3.375 4.59 0 0 1 8 6.75V14" /></g>"##,
    ),
    (
        "org.meridian.Settings",
        r##"<g fill="none" stroke="#2e3436" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M13.065 6.702L14.719 6.933L14.719 9.067L13.065 9.298L12.5 10.669L13.505 11.998L11.998 13.505L10.669 12.5L9.298 13.065L9.067 14.719L6.933 14.719L6.702 13.065L5.331 12.5L4.002 13.505L2.495 11.998L3.5 10.669L2.935 9.298L1.281 9.067L1.281 6.933L2.935 6.702L3.5 5.331L2.495 4.002L4.002 2.495L5.331 3.5L6.702 2.935L6.933 1.281L9.067 1.281L9.298 2.935L10.669 3.5L11.998 2.495L13.505 4.002L12.5 5.331Z" /><circle cx="8" cy="8" r="2" /></g>"##,
    ),
];

/// The app grid's squares on the 24 grid, thinner than the 16 grid's grown.
pub const APP_GRID_24: &str = r##"<rect x="1.188" y="1.188" width="2.375" height="2.375" rx=".5" fill="#2e3436" /><rect x="6.812" y="1.188" width="2.375" height="2.375" rx=".5" fill="#2e3436" /><rect x="12.438" y="1.188" width="2.375" height="2.375" rx=".5" fill="#2e3436" /><rect x="1.188" y="6.812" width="2.375" height="2.375" rx=".5" fill="#2e3436" /><rect x="6.812" y="6.812" width="2.375" height="2.375" rx=".5" fill="#2e3436" /><rect x="12.438" y="6.812" width="2.375" height="2.375" rx=".5" fill="#2e3436" /><rect x="1.188" y="12.438" width="2.375" height="2.375" rx=".5" fill="#2e3436" /><rect x="6.812" y="12.438" width="2.375" height="2.375" rx=".5" fill="#2e3436" /><rect x="12.438" y="12.438" width="2.375" height="2.375" rx=".5" fill="#2e3436" />"##;

/// Names drawn as another icon, linked to it: context, name and target.
pub const LINKS: &[(&str, &str, &str)] = &[
    ("status", "audio-volume-overamplified", "audio-volume-high"),
    (
        "status",
        "microphone-sensitivity-muted",
        "microphone-disabled",
    ),
    ("status", "disk", "../devices/drive-harddisk"),
    (
        "categories",
        "preferences-desktop-font",
        "../mimetypes/font-x-generic",
    ),
    (
        "categories",
        "preferences-desktop-wallpaper",
        "../mimetypes/image-x-generic",
    ),
    (
        "categories",
        "preferences-system-time",
        "../emotes/emoji-recent",
    ),
    (
        "categories",
        "utilities-terminal",
        "../mimetypes/application-x-executable",
    ),
    ("actions", "help-about", "../status/dialog-information"),
    ("devices", "media-removable", "drive-removable-media"),
    ("devices", "audio-input-microphone", "microphone"),
    ("devices", "printer-network", "printer"),
    ("places", "user-bookmarks", "../actions/user-bookmarks"),
    ("places", "folder-bookmark", "../actions/user-bookmarks"),
    ("places", "folder-applications", "../actions/view-grid"),
    ("places", "folder-important", "../status/dialog-warning"),
    ("places", "folder-camera", "../devices/camera-photo"),
    ("places", "folder-cd", "../devices/media-optical"),
    ("places", "folder-code", "../mimetypes/text-x-script"),
    ("places", "folder-development", "../actions/system-run"),
    ("places", "folder-games", "../devices/input-gaming"),
    ("places", "folder-locked", "../actions/system-lock-screen"),
    ("places", "folder-mail", "../status/mail-unread"),
    ("places", "folder-network", "../status/network-wired"),
    ("places", "folder-print", "../devices/printer"),
    ("places", "folder-recent", "../emotes/emoji-recent"),
    (
        "places",
        "folder-script",
        "../mimetypes/application-x-executable",
    ),
    ("places", "folder-sound", "../status/audio-volume-high"),
    ("places", "folder-sync", "../actions/view-refresh"),
    ("places", "folder-tar", "../mimetypes/package-x-generic"),
    ("places", "folder-text", "../mimetypes/text-x-generic"),
    ("places", "folder-unlocked", "../status/changes-allow"),
    ("places", "folder-videocamera", "../devices/camera-video"),
    ("places", "folder-wifi", "../status/network-wireless"),
    ("mimetypes", "application-pdf", "x-office-document"),
    ("mimetypes", "application-x-addon", "package-x-generic"),
    ("mimetypes", "text-plain", "text-x-generic"),
    (
        "mimetypes",
        "x-office-document-template",
        "x-office-document",
    ),
    ("mimetypes", "x-office-drawing-template", "x-office-drawing"),
    (
        "mimetypes",
        "x-office-presentation-template",
        "x-office-presentation",
    ),
    (
        "mimetypes",
        "x-office-spreadsheet-template",
        "x-office-spreadsheet",
    ),
    ("mimetypes", "text-x-csrc", "text-x-script"),
    ("mimetypes", "text-x-chdr", "text-x-script"),
    ("mimetypes", "text-x-c++src", "text-x-script"),
    ("mimetypes", "text-x-c++hdr", "text-x-script"),
    ("mimetypes", "text-x-objcsrc", "text-x-script"),
    ("mimetypes", "text-x-objc++src", "text-x-script"),
    ("mimetypes", "text-rust", "text-x-script"),
    ("mimetypes", "text-x-python", "text-x-script"),
    ("mimetypes", "text-x-python3", "text-x-script"),
    ("mimetypes", "application-x-shellscript", "text-x-script"),
    ("mimetypes", "text-x-java", "text-x-script"),
    ("mimetypes", "text-x-go", "text-x-script"),
    ("mimetypes", "application-javascript", "text-x-script"),
    ("mimetypes", "application-typescript", "text-x-script"),
    ("mimetypes", "text-css", "text-x-script"),
    ("mimetypes", "text-html", "text-x-script"),
    ("mimetypes", "text-x-makefile", "text-x-script"),
    ("mimetypes", "text-x-csharp", "text-x-script"),
    ("mimetypes", "text-x-kotlin", "text-x-script"),
    ("mimetypes", "text-x-scala", "text-x-script"),
    ("mimetypes", "text-x-vala", "text-x-script"),
    ("mimetypes", "text-x-lua", "text-x-script"),
    ("mimetypes", "application-x-ruby", "text-x-script"),
    ("mimetypes", "application-x-perl", "text-x-script"),
    ("mimetypes", "application-x-php", "text-x-script"),
    ("mimetypes", "text-x-meson", "text-x-script"),
    ("mimetypes", "text-x-cmake", "text-x-script"),
    ("mimetypes", "text-x-qml", "text-x-script"),
    ("mimetypes", "application-vnd.dart", "text-x-script"),
    ("mimetypes", "text-x-haskell", "text-x-script"),
    ("mimetypes", "text-x-fortran", "text-x-script"),
];
