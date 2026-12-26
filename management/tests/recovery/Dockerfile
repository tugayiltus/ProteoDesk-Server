# The management service as it was built on the runner, for the test of backup and restore.
FROM ubuntu:24.04@sha256:541f4bc68ba6724c7bbf055e3f8e9fd1be134f690a5521a22e7904249ed82f09
COPY ca-certificates.crt /etc/ssl/certs/
COPY proteodesk-management /usr/local/bin/
USER 10001
HEALTHCHECK --interval=1s --timeout=5s --retries=60 CMD ["bash", "-c", "exec 3<>/dev/tcp/127.0.0.1/21114 && printf 'GET /admin/v1/health HTTP/1.0\\r\\n\\r\\n' >&3 && grep -q '\"ok\"' <&3"]
ENTRYPOINT ["proteodesk-management"]
CMD ["serve"]
