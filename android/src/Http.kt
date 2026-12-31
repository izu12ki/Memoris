package io.github.izu12ki.memoris

import java.net.HttpURLConnection
import java.net.URL

/**
 * 通信 1 件。Rust（src/sync/android.rs）だけが使い、並べることと待ちすぎないことは Rust が決める。
 * 失敗は例外のまま Rust に返す。例外の文には住所が入ることがあるので、記録しない。
 */
class Http(url: String, method: String) {
    private val connection = URL(url).openConnection() as HttpURLConnection

    /** 切った後に、送り始めない。 */
    @Volatile private var isCut = false

    init {
        connection.requestMethod = method
        connection.instanceFollowRedirects = false
        connection.useCaches = false
        // 決めなければ、機種の名前を送り、縮めた答えを頼む。
        header("User-Agent", "Memoris")
        header("Accept-Encoding", "identity")
    }

    fun header(name: String, value: String) = connection.setRequestProperty(name, value)

    /** `length` は送る中身の長さ。なければ -1。 */
    fun open(length: Int, connectMillis: Int, waitMillis: Int) {
        connection.connectTimeout = connectMillis
        connection.readTimeout = waitMillis
        if (length >= 0) {
            connection.doOutput = true
            // 決めなければ、フォームの中身だと伝える。
            header("Content-Type", "application/octet-stream")
            connection.setFixedLengthStreamingMode(length)
        }
        check(!isCut)
        connection.connect()
    }

    fun write(part: ByteArray) {
        check(!isCut)
        connection.outputStream.write(part)
    }

    /** 答えの状態。 */
    fun answer(): Int {
        check(!isCut)
        // 閉じると、長さが足りないことも分かる。
        if (connection.doOutput) connection.outputStream.close()
        return connection.responseCode
    }

    /** 名前と値を、交互に並べたもの。 */
    fun headers(): Array<String> =
        connection.headerFields.flatMap { (name, values) ->
            if (name == null) emptyList() else values.flatMap { listOf(name, it) }
        }.toTypedArray()

    /** 読めた長さ。終わりなら 0。 */
    fun read(part: ByteArray): Int {
        val body = (if (connection.responseCode < 400) connection.inputStream else connection.errorStream) ?: return 0
        val size = body.read(part)
        if (size >= 0) return size
        body.close()
        return 0
    }

    /** ほかのスレッドから呼んで、待っているものを終わらせる。 */
    fun cut() {
        isCut = true
        connection.disconnect()
    }

    companion object {
        /** Rust が作ったスレッドからは、アプリのクラスを探せないので、先に覚えさせる。 */
        @JvmStatic external fun prepare()
    }
}
