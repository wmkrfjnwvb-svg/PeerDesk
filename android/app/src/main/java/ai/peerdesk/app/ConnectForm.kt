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
