# The stand-in for the Podnest image. Build it from the folder "install".
FROM python:3.13-alpine
COPY tests/stand-in/wheels /wheels
RUN pip install --no-index --find-links /wheels pg8000 && rm -r /wheels
COPY tests/stand-in/server.py /server.py
RUN printf '#!/bin/sh\nexec python /server.py "$@"\n' >/usr/local/bin/podnest-server && chmod 755 /usr/local/bin/podnest-server
COPY server /usr/share/podnest
ARG CADDY_IMAGE
ARG POSTGRES_IMAGE
RUN printf 'CADDY_IMAGE=%s\nPOSTGRES_IMAGE=%s\n' "$CADDY_IMAGE" "$POSTGRES_IMAGE" > /usr/share/podnest/versions.env
ARG VERSION
ARG SCHEMA=1
ARG BREAK=
ENV VERSION=$VERSION SCHEMA=$SCHEMA BREAK=$BREAK PYTHONUNBUFFERED=1
LABEL org.opencontainers.image.version=$VERSION
# The scripts must not depend on the user that the image names.
USER nobody
STOPSIGNAL SIGKILL
ENTRYPOINT ["podnest-server"]
