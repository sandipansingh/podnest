FROM nginx:1.31-alpine
# The image fills ${PORT} into this template when the container starts.
ENV PORT=8080
COPY default.conf.template /etc/nginx/templates/default.conf.template
COPY index.html /usr/share/nginx/html/index.html
