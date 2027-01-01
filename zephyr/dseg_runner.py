'''Zephyr west runner for dseg. Needs Zephyr 4.1 or later.'''

from pathlib import Path

from runners.core import FileType, RunnerCaps, ZephyrBinaryRunner

DEFAULT_GDB_PORT = 3333


class DsegBinaryRunner(ZephyrBinaryRunner):
    '''Runner front-end for dseg.'''

    def __init__(self, cfg, args):
        super().__init__(cfg)
        self.dseg = args.dseg
        self.gdb_port = args.gdb_port
        self.erase = args.erase
        # west and its boards ask for --reset when they want it; only --no-reset changes
        # what dseg does by default.
        self.reset = args.reset is not False
        self.load = getattr(args, 'load', True)
        self.dt_flash = args.dt_flash
        self.under_reset = args.connect_under_reset

        self.target_args = []
        if args.chip:
            self.target_args += ['--chip', args.chip]
        if args.dev_id:
            self.target_args += ['--probe', args.dev_id.removeprefix('probe:')]
        self.speed_args = ['--speed-khz', str(args.speed)] if args.speed else []
        self.tool_opt = args.tool_opt

    @classmethod
    def name(cls):
        return 'dseg'

    @classmethod
    def capabilities(cls):
        caps = {
            'commands': {'flash', 'debug', 'debugserver', 'attach', 'rtt'},
            'dev_id': True,
            'flash_addr': True,
            'erase': True,
            'reset': True,
            'tool_opt': True,
            'file': True,
        }
        # Zephyr 4.4 added `west debug --no-load`.
        if hasattr(RunnerCaps, 'skip_load'):
            caps['skip_load'] = True
        return RunnerCaps(**caps)

    @classmethod
    def do_add_parser(cls, parser):
        parser.add_argument('--chip',
                            help='chip name, such as MIMXRT1062CVL5B; detected if not given')
        parser.add_argument('--dseg', default='dseg',
                            help='path to dseg, default is dseg')
        parser.add_argument('--speed', type=int,
                            help='SWD clock in kHz')
        parser.add_argument('--connect-under-reset', action='store_true',
                            help='hold the target in reset while connecting to flash it')
        parser.add_argument('--gdb-port', type=int, default=DEFAULT_GDB_PORT,
                            help=f'GDB server port, default is {DEFAULT_GDB_PORT}')

    @classmethod
    def dev_id_help(cls):
        return '''select a probe by the id that `dseg call probe.list` shows,
                  such as stlink-004A00213433'''

    @classmethod
    def tool_opt_help(cls):
        return '''additional option for the dseg command that is run,
                  such as --pack=/path/to/chip.pack'''

    @classmethod
    def do_create(cls, cfg, args):
        return DsegBinaryRunner(cfg, args)

    def do_run(self, command, **kwargs):
        self.dseg = self.require(self.dseg)
        if command == 'flash':
            self.flash('run' if self.reset else 'halt')
        elif command == 'rtt':
            self.rtt()
        elif command == 'debugserver':
            self.check_call(self.gdb_server('reset-halt'))
        else:
            self.debug(command)

    def flash(self, then):
        cmd = [self.dseg, 'flash', *self.target_args, *self.speed_args, *self.tool_opt,
               '--then', then]
        if self.under_reset:
            cmd += ['--connect', 'reset-halt']
        if self.erase:
            cmd += ['--erase']
        self.check_call(cmd + self.file_args())

    def file_args(self):
        '''The file to flash, and its address if it doesn't carry one.'''
        if self.cfg.file is not None:
            path, kind = self.cfg.file, self.cfg.file_type
        # A signed image exists as hex and bin only; the ELF is the one before signing.
        elif self.is_file(self.cfg.hex_file):
            path, kind = self.cfg.hex_file, FileType.HEX
        elif self.is_file(self.cfg.bin_file):
            path, kind = self.cfg.bin_file, FileType.BIN
        else:
            self.ensure_output('elf')
            path, kind = self.cfg.elf_file, FileType.ELF
        if kind == FileType.BIN and self.dt_flash:
            address = self.flash_address_from_build_conf(self.build_conf)
            return ['--base-address', hex(address), path]
        return [path]

    def gdb_server(self, connect):
        cmd = [self.dseg, 'gdb', *self.target_args, *self.speed_args, *self.tool_opt,
               '--port', str(self.gdb_port), '--connect', connect]
        if self.is_file(self.cfg.elf_file):
            cmd += ['--image', self.cfg.elf_file]
        return cmd

    def debug(self, command):
        if self.cfg.gdb is None:
            raise RuntimeError('no GDB found; set CMAKE_GDB or use `west debugserver`')
        self.ensure_output('elf')
        client = [self.cfg.gdb, self.cfg.elf_file,
                  '-ex', f'target extended-remote localhost:{self.gdb_port}']
        if command == 'debug':
            if self.load:
                # Not GDB's `load`: it would write the ELF, which isn't signed.
                self.flash('reset-halt')
            client += ['-ex', 'monitor reset halt']
        self.run_server_and_client(self.gdb_server('attach'), client)

    def rtt(self):
        cmd = [self.dseg, 'rtt', *self.target_args, *self.tool_opt]
        if self.is_file(self.cfg.elf_file):
            cmd += ['--elf', self.cfg.elf_file]
        # Newer Zephyr versions renamed run_client.
        getattr(self, 'check_call_ignore_sigint', self.run_client)(cmd)

    @staticmethod
    def is_file(path):
        return path is not None and Path(path).is_file()
