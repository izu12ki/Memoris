package io.github.izu12ki.memoris

import android.content.Context
import android.os.Bundle
import android.view.inputmethod.InputMethodManager
import dev.rune.RuneActivity

/**
 * 開いた直後と、戻ってきて今日のノートに移ったときに、キーボードを出す。
 * Rune は窓が入力を受け付ける前に頼むので、無視されることがある。受け付けられるまで、3 秒だけ頼み直す。
 */
class MemorisActivity : RuneActivity() {
    private val ask = Runnable { askForKeyboard() }
    private var tries = 0

    /** 離れたときに、入力欄にカーソルがあったか。 */
    private var wasWriting = false

    override fun onCreate(savedInstanceState: Bundle?) {
        // 画面ができるとすぐに同期が始まることがあるので、その前に通信を使えるようにする。
        System.loadLibrary("memoris")
        Http.prepare()
        super.onCreate(savedInstanceState)
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        runeView.removeCallbacks(ask)
        if (!hasFocus) {
            wasWriting = runeView.onCheckIsTextEditor()
        } else if (!wasWriting) {
            // 書いている途中で離れたなら、頼み直さなくても元の形に戻る。
            tries = 60
            askForKeyboard()
        }
    }

    private fun askForKeyboard() {
        if (tries <= 0 || !hasWindowFocus()) return
        tries -= 1
        val keyboard = getSystemService(Context.INPUT_METHOD_SERVICE) as InputMethodManager
        // 読んでいた場所に戻ったときなど、入力欄がなければ出さない。
        if (runeView.onCheckIsTextEditor() && keyboard.showSoftInput(runeView, 0)) {
            tries = 0
        } else {
            runeView.postDelayed(ask, 50)
        }
    }
}
