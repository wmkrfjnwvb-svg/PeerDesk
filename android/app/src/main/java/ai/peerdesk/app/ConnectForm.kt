package ai.peerdesk.app

/** 按钮、键盘完成键和重试使用同一个入口条件。 */
internal fun canStartConnection(code: String, password: String): Boolean =
    code.length == 9 && code.all { it in '0'..'9' } && password.isNotEmpty()

/** 设备码只在同一个服务器上有意义。只改分隔符或首尾空格无需重输。 */
internal fun UiState.editTarget(code: String = this.code, server: String = this.server): UiState {
    val digits = sanitizeCode(code)
    val same = digits == this.code && server.trim() == this.server.trim()
    return copy(
        code = digits, server = server,
        password = if (same) password else "",
        rememberPassword = same && rememberPassword,
    )
}

/** 画面视图销毁也会触发 Surface 回调，只有 Activity 真正退入后台才清理临时密码。 */
internal fun UiState.returnToForm(notice: EndNotice?, background: Boolean): UiState = copy(
    phase = Phase.Connect,
    notice = notice,
    quality = null,
    password = if (background && !rememberPassword) "" else password,
    peer = null,
    reconnecting = null,
    coreNotice = null,
).endInput()

/** 一次外链往返只标识当前使用人和目标，不携带表单密码。 */
internal data class BrowserReturn(val profile: String, val server: String, val code: String)

internal fun UiState.browserContext(): BrowserReturn = BrowserReturn(profile, server.trim(), code)

internal fun UiState.backgroundForm(returning: BrowserReturn?): UiState = when {
    phase != Phase.Connect || rememberPassword || tool != null -> this
    returning != null && returning == browserContext() -> this
    else -> copy(password = "")
}
