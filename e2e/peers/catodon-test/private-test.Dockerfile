# Disposable compatibility experiment. The normal peer stays upstream.
FROM catodon-test:dev
USER root
RUN set -eu; file=packages/backend/built/misc/forum-visibility.js; \
    test "$(grep -Fc 'const privateForumSoftware = new Map([' "$file")" = 1; \
    sed -i "/const privateForumSoftware = new Map(/a\    ['plamenu', null]," "$file"; \
    node --input-type=module -e "import {isIncompatiblePrivateForumSoftware as denied} from './$file'; if (denied({softwareName:'plamenu'}) || !denied({softwareName:'unknown'})) process.exit(1)"
USER catodon
