# Writes <image>.functions.tsv (rva_start, rva_end, name; hex, image-relative) and <image>.segments.tsv for the open
# database: what tools/linux/symbolize.py uses to name samples in title code. Run by ida_analyse.py,
# or alone:  python3 ida_export.py <database.i64>
import os, sys

def export(out_dir, image):
    import ida_funcs, ida_nalt, ida_segment, ida_name
    base = ida_nalt.get_imagebase()
    tmp = os.path.join(out_dir, image + ".functions.tsv.tmp")
    with open(tmp, "w") as fh:
        fh.write("# imagebase 0x%x\n" % base)
        for i in range(ida_funcs.get_func_qty()):
            f = ida_funcs.getn_func(i)
            name = ida_funcs.get_func_name(f.start_ea) or "sub_%x" % f.start_ea
            dem = ida_name.demangle_name(name, 0) or name
            fh.write("%x\t%x\t%s\n" % (f.start_ea - base, f.end_ea - base, dem))
    os.replace(tmp, os.path.join(out_dir, image + ".functions.tsv"))
    with open(os.path.join(out_dir, image + ".segments.tsv"), "w") as fh:
        for i in range(ida_segment.get_segm_qty()):
            s = ida_segment.getnseg(i)
            fh.write("%x\t%x\t%s\n" % (s.start_ea - base, s.end_ea - base, ida_segment.get_segm_name(s)))
    print("exported", ida_funcs.get_func_qty(), "functions to", out_dir, flush=True)

if __name__ == "__main__":
    import idapro
    idapro.open_database(sys.argv[1], run_auto_analysis=False)
    import ida_auto; ida_auto.auto_wait()
    p = os.path.abspath(sys.argv[1]); export(os.path.dirname(p), os.path.basename(p).removesuffix(".i64"))
    idapro.close_database(save=False)
