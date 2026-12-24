python do_build() {
    bb.fatal("intentional recipe failure")
}
addtask build
