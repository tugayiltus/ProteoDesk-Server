# Laboratory

Two stock RustDesk 1.5.5 arm64 Linux clients and stock server 1.1.16 on an internal Docker network. No published ports, no internet route. Images and the client package are pinned by checksum. It needs a computer with arm64 and Docker. The results and everything that it builds are in `target/`.

    ./lab.sh up                # downloads the client the first time
    ./configure.sh
    ./cases.sh direct relay restart wrong-password wrong-key offline no-internet
    ./lab.sh down              # removes the containers and their volumes

A session counts as working only when text typed in the window of the controller creates a file on the target.

GitHub Actions runs the laboratory at night and by hand: `.github/workflows/proteodesk-laboratory.yml`.
