# Offers dseg to `west flash` and `west debug`. Include it from a board's board.cmake, after
# board_runner_args(dseg "--chip=<chip name>").

board_set_flasher_ifnset(dseg)
board_set_debugger_ifnset(dseg)
board_finalize_runner_args(dseg "--dt-flash=y")
