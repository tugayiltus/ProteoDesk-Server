Source: proteodesk-server
Section: net
Priority: optional
Maintainer: Tugay İLTUŞ <315505300+tugayiltus@users.noreply.github.com>
Build-Depends: debhelper (>= 10), pkg-config
Standards-Version: 4.5.0
Homepage: https://github.com/tugayiltus/ProteoDesk-Server

Package: proteodesk-server-hbbs
Architecture: {{ ARCH }}
Depends: systemd ${misc:Depends}
Description: ProteoDesk Server
 Self-host your own ProteoDesk Server, it is free and open source.

Package: proteodesk-server-hbbr
Architecture: {{ ARCH }}
Depends: systemd ${misc:Depends}
Description: ProteoDesk Server
 Self-host your own ProteoDesk Server, it is free and open source.
 This package contains the ProteoDesk relay server.

Package: proteodesk-server-utils
Architecture: {{ ARCH }}
Depends: ${misc:Depends}
Description: ProteoDesk Server
 Self-host your own ProteoDesk Server, it is free and open source.
 This package contains the proteodesk-utils program.
