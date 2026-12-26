# hbbs and hbbr from ../lab/build-hbbs.sh, which are static programs.
FROM scratch
COPY hbbs hbbr /usr/bin/
ENV PATH=/usr/bin
WORKDIR /root
