python do_build() {
    import pathlib
    pathlib.Path(d.getVar("TOPDIR"), "built.txt").write_text("built\n")
}
addtask build
python do_check() {
    import pathlib
    assert pathlib.Path(d.getVar("TOPDIR"), "built.txt").read_text() == "built\n"
}
addtask check after do_build
