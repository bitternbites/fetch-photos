package app.fetchphotos

/**
 * Bindings to the Rust engine (rust/fetch-photos, libfetch_photos.so), which holds the app's
 * Model-View-Update loop. The app sends UI messages as JSON and renders the JSON view.
 * None of these calls block on the camera.
 */
object Native {
    init {
        System.loadLibrary("fetch_photos")
    }

    /** Starts the engine; returns an opaque handle. `dataDir` holds partial files and the saved list. */
    @JvmStatic external fun engineStart(dataHome: String, guid: ByteArray, name: String): Long

    @JvmStatic external fun engineStop(engine: Long)

    /**
     * Sends one message, for example `{"type":"download","handles":[33]}`.
     * Types: connect, disconnect, refresh, download, cancel, network, gallerySaved, galleryFailed.
     * Returns null, or an error if the JSON was not understood.
     */
    @JvmStatic external fun engineDispatch(engine: Long, json: String): String?

    /** The current view as JSON. `items` is present only if it changed since [knownItemsVersion]. */
    @JvmStatic external fun engineView(engine: Long, knownItemsVersion: Long): String?

    /** JPEG thumbnail bytes the engine has loaded, or null. */
    @JvmStatic external fun engineThumb(engine: Long, handle: Int): ByteArray?

    /** Parses the camera's Wi-Fi QR code; JSON {ssid, password, model, mac}, or null if it is not one. */
    @JvmStatic external fun parseCameraQr(text: String): String?

    /**
     * The JPEG that would print: [path] laid out on [paper] ("card" or "square") with
     * [layout] (`{"mode":"fit"}` or `{"mode":"fill","focusX":0.5,"focusY":0.5}`). Null if
     * the photo cannot be read. Takes a moment the first time for a large photo.
     */
    @JvmStatic external fun printPreview(path: String, paper: String, layout: String): ByteArray?

    /** Log lines since the last call. */
    @JvmStatic external fun engineLog(engine: Long): String?
}
