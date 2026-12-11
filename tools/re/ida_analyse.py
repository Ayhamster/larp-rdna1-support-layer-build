# One-time, inside the IDA container: full auto-analysis of one image, saved as <image>.i64 beside it,
# then <image>.functions.tsv exported (see ida_export.py).
#   python3 ida_analyse.py /home/carl/ida-share/larp/<build>/game_scarlett_master.exe
import os, sys, time, idapro
path = sys.argv[1]
t = time.time()
idapro.enable_console_messages(True)
rc = idapro.open_database(path, run_auto_analysis=True)
print("open rc", rc, flush=True)
import ida_auto, ida_funcs, ida_hexrays
ida_auto.auto_wait()
print("functions", ida_funcs.get_func_qty(), "hexrays", ida_hexrays.init_hexrays_plugin(),
      "secs", int(time.time() - t), flush=True)
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ida_export
ida_export.export(os.path.dirname(path), os.path.basename(path))
idapro.close_database(save=True)
print("saved", flush=True)
