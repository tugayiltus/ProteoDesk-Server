# Stands in for the management service: it changes the database at the start and becomes healthy, or not.
FROM postgres:17-alpine@sha256:84962f84a57fd2e6333de040999ad81cb6497e10bbf428579955fec06c5db325
ARG MIGRATION HEALTHY
ENV MIGRATION=$MIGRATION HEALTHY=$HEALTHY
COPY start.sh /start.sh
HEALTHCHECK --interval=1s --timeout=5s --retries=15 CMD ["test", "-e", "/tmp/healthy"]
ENTRYPOINT ["sh", "/start.sh"]
