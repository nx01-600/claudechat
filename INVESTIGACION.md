# Investigación: hablarle a Claude Code desde el celular

Fecha: 2026-10-31

## Lo que se busca

1. Mandarle mensajes a una sesión de Claude Code que está corriendo en el PC, desde el celular.
2. Poder elegir a qué sesión va el mensaje cuando hay varias abiertas.
3. Que Claude pueda mandar archivos al celular, incluidos archivos grandes.
4. Que no dependa de Remote Control (el relé de la cuenta de Claude), sino que sea algo propio o interno.
5. Preferencia: WhatsApp gratis y sin nada ilegal. Si no se puede, Discord u otra opción. Telegram queda descartado (cuenta baneada).

## Hallazgo principal: Claude Code ya trae el mecanismo ("Channels")

Desde la v2.1.80 (marzo 2026, todavía en *research preview*), Claude Code tiene **Channels**:

- Un *channel* es un servidor MCP que corre **en el mismo PC** como subproceso de la sesión. Mete mensajes en la sesión que está corriendo, y Claude responde por el mismo canal.
- Se activa al abrir la sesión: `claude --channels plugin:discord@claude-plugins-official`.
- Plugins oficiales: Telegram, Discord e iMessage.
- Se puede construir un canal propio. Basta con un servidor MCP que declare la capacidad `claude/channel` y emita `notifications/claude/channel`. Mientras dure el preview, los canales propios se prueban con `claude --dangerously-load-development-channels server:<nombre>`.
- Solo pasan los remitentes emparejados. El resto se descarta.

Qué significa para este proyecto:

- **Los mensajes no pasan por Anthropic.** Van de la app de chat al PC directamente. Remote Control sí usa el relé de Anthropic.
- **Requisito de autenticación.** Según guías de terceros (sin confirmación oficial), el preview exige que Claude Code esté logueado con claude.ai, no con API key. Eso ya se cumple en uso normal. Una sesión que corra sobre el gateway de DeepSeek probablemente no tendrá Channels.
- **Límite clave: un bot por sesión.** El diseño oficial es 1 a 1. Para elegir sesión hace falta un "hub" que reciba todos los mensajes y los reparta. Ya existen hubs de la comunidad (ver abajo).
- La sesión tiene que estar abierta. Si el PC se suspende o se cierra la terminal, el canal deja de recibir.

## Opciones por plataforma

### WhatsApp

Hay dos caminos, y son muy distintos.

**A. API oficial de WhatsApp Cloud (Meta). Legal, sin riesgo de baneo.**

- Plugin de la comunidad que ya la usa como canal: `riasistemas/claude-channel-whatsapp`.
- Requiere una cuenta de desarrollador de Meta y un número de WhatsApp Business. Ese número no puede estar usándose en la app normal.
- Meta da un **número de prueba gratis** que solo puede escribirle a destinatarios en una lista blanca. Ahí se agregaría tu número personal. Hay que confirmar si ese número de prueba también **recibe** mensajes de los destinatarios en la lista; una fuente dice que no.
- Documentos de hasta 100 MB (imágenes 5 MB, video y audio 16 MB).
- **Costo:** desde el 1 de octubre de 2026 Meta cobra también los mensajes de servicio (las respuestas dentro de la ventana de 24 horas). Varias fuentes dicen que siguen gratis los primeros **1.000 mensajes de servicio al mes** por número, pero no lo pude confirmar en la página oficial de Meta. Para uso personal probablemente se queda en el tramo gratis, pero hay que verificarlo antes de comprometerse.
- Limitación conocida del plugin: no maneja bien varias sesiones con el mismo directorio de estado.
- Contras: el proceso de alta en Meta es engorroso, y además del PC necesitas exponer un webhook público (túnel tipo Cloudflare Tunnel o ngrok).

**B. Librerías no oficiales (Baileys / whatsmeow). Gratis y fácil, pero viola los términos de WhatsApp.**

- Se conectan como "dispositivo vinculado" (igual que WhatsApp Web) escaneando un QR. No hace falta Meta ni API keys.
- Proyectos: `lharries/whatsapp-mcp` (unas 6.300 estrellas, Go + Python, MIT) y `rich627/whatsapp-claude-plugin` (Baileys, como canal).
- **Riesgo real de baneo.** Todas las fuentes coinciden: es ingeniería inversa y viola los términos de servicio. Hay reportes de oleadas de baneo y de baneos sin aviso desde la segunda mitad de 2025. Que este proyecto no termine igual que Telegram es la razón principal para tener cuidado.
- Mitigación si se elige: **no usar tu número personal para el bot.** Usar una SIM aparte y barata solo para el bot, que le escriba a tu número personal. Si Meta banea, se pierde solo esa SIM. Igual es una zona gris (no es ilegal, pero sí incumple los términos).

### Discord

- **Plugin oficial de Anthropic**, la opción más simple de montar (bot propio, gratis).
- **Límite de archivos:** desde agosto de 2026 la cuenta gratis subió de 10 MB a **20 MB por archivo**. Los bots tienen tope de 25 MiB por mensaje en total (dato de terceros, sin verificar en la documentación de Discord). Para archivos más grandes hay que mandar un enlace (ver "Archivos grandes").
- La elección de sesión encaja natural con Discord: **un canal de texto por sesión** dentro de un servidor privado tuyo, o un hub con comandos.
- Sin riesgo de baneo por uso normal de bots.

### Matrix (Element), autoalojado

- Es la opción **más "interna"**: el servidor (Conduit o Synapse) corre en tu PC o en un VPS. Nada pasa por terceros.
- Existe un canal de la comunidad: `zekker6/claude-code-channel-matrix` (conversación de dos vías y aprobación de permisos desde el celular). No confirmé si sube archivos.
- **Límite de archivos configurable** (hay gente subiendo 120 a 500 MB ajustando el servidor y el proxy).
- Contra: más montaje (servidor, dominio o túnel, cuentas). La app Element en el celular funciona bien.

### ntfy (solo notificaciones, una vía)

- Sirve para que **Claude te mande** cosas: avisos y archivos. No sirve para que tú le escribas.
- ntfy.sh público: unos 15 MB por archivo. Autoalojado: sin ese límite. El tema público se puede leer si alguien adivina el nombre.
- `mcgram` (PyPI) ya trae una herramienta `send_file` por ntfy o Telegram.
- Útil como complemento, no como solución completa.

### Clientes móviles de Claude Code (no son chat, pero cubren "elegir sesión")

- **Happy Coder** (`happy.engineering`): app móvil y web de código abierto que controla varias sesiones de Claude Code. El relé es de código abierto, cifrado de extremo a extremo y **autoalojable** (unas 900 líneas). Hay forks con Docker Compose (`hitosea/happy`).
- Cubre muy bien "ver y elegir sesión". No está claro que sirva para "mándame este archivo al celular".

## Elegir sesión: hubs que ya existen

Como Channels es 1 bot por sesión, para escoger sesión hace falta un intermediario:

| Proyecto | Frontend | Cómo enruta |
|---|---|---|
| ChannelHub (`mahdi-awadi/channelhub`) | Telegram, web, CLI | Un daemon para todas las sesiones; `/list`, mandar a una sesión por nombre, broadcast |
| Conductor (`CodefiLabs/conductor`) | Telegram | Enrutado semántico con IA; abre sesión nueva si no hay coincidencia |
| Oh My Team | Telegram | Un grupo con un tema (*topic*) por sesión |
| Claude Code Wingman | WhatsApp | Monitor maestro que avisa por WhatsApp cuando una sesión pide aprobación |

Casi todos están atados a Telegram, que para ti no sirve. **No encontré un hub listo que haga WhatsApp o Discord con elección de sesión.** Ese es el hueco que justificaría construir algo.

## Archivos grandes (aplica a cualquier plataforma)

El límite de archivos de la app de chat deja de importar si Claude manda un **enlace** en vez del archivo:

- Un servidor HTTP mínimo en el PC que sirve una carpeta de "salida".
- Acceso desde el celular por **Tailscale** (red privada gratis, nada público) o un túnel.
- Claude deja el archivo en esa carpeta y te manda el enlace por el chat. Sin límite de tamaño y sin pasar por Discord ni Meta.

Con esto, Discord deja de quedar descartado por el tema de archivos.

## Conclusiones

1. **No hace falta inventar el transporte.** Claude Code Channels ya resuelve "mensaje del celular a la sesión" de forma local, sin el relé de Anthropic.
2. **WhatsApp:** la vía legal (Cloud API) es gratis o casi gratis para uso personal, pero el alta en Meta es pesada y el cobro desde octubre de 2026 hay que verificarlo. La vía fácil (Baileys o whatsmeow) arriesga un baneo. Solo la usaría con una SIM dedicada para el bot.
3. **Discord** es lo más rápido y sin riesgos: plugin oficial, gratis, 20 MB por archivo, y un canal por sesión resuelve elegir sesión. Los archivos grandes se resuelven con enlace por Tailscale.
4. **Matrix autoalojado** es lo más "propio", a cambio de más montaje.
5. **Lo que falta y podríamos construir:** un hub pequeño que se conecte **una sola vez** a la plataforma elegida y reparta mensajes entre sesiones. Comandos como `/sesiones` y `/usar <nombre>`, o un canal por sesión. Más una herramienta `enviar_archivo` que suba el archivo o mande el enlace si es grande. Sería un servidor MCP de canal propio más un daemon, del tamaño de ChannelHub.

## Recomendación

- **Para probar hoy, sin construir nada:** plugin oficial de Discord en un servidor privado, una sesión por canal. Así se valida si el flujo realmente sirve en el día a día.
- **Si se valida y se quiere elegir sesión desde un solo chat:** construir el hub propio sobre Discord, con la opción de enlace por Tailscale para archivos grandes. El hub se puede diseñar para que la plataforma sea intercambiable y más adelante añadir WhatsApp.
- **WhatsApp:** dejarlo como segunda fase. Primero verificar en Meta si el número de prueba recibe mensajes y si los 1.000 mensajes de servicio gratis siguen vigentes. Si no, la única ruta es Baileys con una SIM dedicada, sabiendo el riesgo.

## Pendientes por verificar antes de decidir

- Si el número de prueba de la Cloud API puede **recibir** mensajes de los destinatarios en la lista blanca.
- El tramo gratis de mensajes de servicio de WhatsApp desde el 1 de octubre de 2026, en la página oficial de Meta.
- Si Channels exige login de claude.ai (afecta a sesiones con el gateway de DeepSeek).
- Si el canal de Matrix de zekker6 sube archivos.
- Cómo enruta exactamente ChannelHub (para copiar el diseño si se construye el hub).

## Fuentes

- Channels (documentación oficial): https://code.claude.com/docs/en/channels
- Channels, referencia para canales propios: https://code.claude.com/docs/en/channels-reference
- Guía de Channels (requisito de login, terceros): https://www.lowcode.agency/blog/claude-code-channels
- Channels es 1 bot por sesión: https://dev.to/erkandogan/claude-codes-channel-system-is-limited-to-one-bot-one-terminal-heres-how-i-fixed-it-1dj4
- ChannelHub: https://sharedcontext.ai/plugins/external/mahdi-awadi/channelhub
- Conductor: https://github.com/CodefiLabs/conductor
- Claude Code Wingman: https://www.neura.market/ai-agents/skills/open-claw/yossiovadia/claude-code-wingman
- Canal de WhatsApp con la Cloud API: https://github.com/riasistemas/claude-channel-whatsapp
- Plugin de WhatsApp con Baileys: https://mcpservers.org/servers/rich627/whatsapp-claude-plugin
- whatsapp-mcp (lharries): https://claudelog.com/addons/whatsapp-mcp
- Petición de WhatsApp como canal oficial: https://github.com/anthropics/claude-code/issues/36814
- Riesgo de baneo con librerías no oficiales: https://whatsapp.checkleaked.cc/blog/best-open-source-whatsapp-libraries , https://nicastelo.github.io/whatsmeow-node/docs/faq , https://zylos.ai/research/2026-01-26-whatsapp-api-automation
- Precios de WhatsApp (oficial): https://developers.facebook.com/docs/whatsapp/pricing
- Cobro de mensajes de servicio desde octubre de 2026: https://respond.io/blog/whatsapp-pricing-change-2026 , https://www.ycloud.com/blog/whatsapp-service-messages-24-hour-window-pricing
- Número de prueba de la Cloud API: https://help.wanotifier.com/en/article/test-phone-number-limitations-kt0ly2/
- Límites de medios de WhatsApp: https://docs.zernio.com/platforms/whatsapp/reference
- Discord sube el límite a 20 MB: https://es.digitaltrends.com/sociales/discord-duplica-el-limite-de-archivos-para-usuarios-gratuitos/ , https://neowin.net/news/discord-raises-file-size-upload-limit-for-its-non-subscribers/
- Límites de bots de Discord (terceros): https://devtoollab.com/blog/discord-file-size-limit
- Canal de Matrix: https://skillselion.com/skills/zekker6/claude-code-channel-matrix/plugins/matrix-channel
- Límites de subida en Matrix autoalojado: https://forum.yunohost.org/t/unable-to-adjust-file-size-limits-in-conduit/35188
- mcgram (ntfy y send_file): https://pypi.org/project/mcgram/
- Happy Coder: https://happy.engineering/docs/features , https://github.com/hitosea/happy

---

# Segunda ronda (2026-11-02): opciones sin número de teléfono

Descartados: Telegram (baneado), WhatsApp (pide un segundo número), Discord (notificaciones raras en el celular y 20 MB por archivo).

| | App web propia por Tailscale | Matrix autoalojado | SimpleX | ntfy autoalojado | Delta Chat | Signal (signal-cli) |
|---|---|---|---|---|---|---|
| Canal de Claude ya hecho | No (hay proyectos parecidos) | Sí, varios | No | No | No | No |
| Cuenta o número | Ninguno | Cuenta propia en tu servidor | Ninguno | Ninguno | Dirección tipo correo | Tu número |
| Archivos | Sin límite (se bajan del PC) | 100 MB por defecto, configurable | 1 GB (dato de 2023), caducan a los 2 días | 15 MB por defecto, configurable | Malo para archivos grandes | Límite de Signal |
| Notificaciones | Web Push: Android bien; iPhone con iOS 16.4+ y la app en la pantalla de inicio | Hay que montar un servicio de push, sin verificar | Android bien con la batería sin restricción; en iPhone débiles | En iPhone necesita reenviar por ntfy.sh | Sin verificar | Buenas |
| Riesgo de baneo | Ninguno | Ninguno | Ninguno | Ninguno | Ninguno | Incierto |
| Esfuerzo | Medio: hay que escribir la interfaz | Alto: el servidor no tiene build para Windows (Docker o WSL) | Medio: el bot no tiene soporte claro para Windows | Medio: no es un chat | Medio | Bajo, pero usa tu número |

## Conclusión

1. **Recomendada: canal propio más una app web (PWA) servida desde el PC por Tailscale.**
   - Es lo más directo: no pasa por terceros, no pide cuenta y no hay riesgo de baneo.
   - Los archivos se bajan directo del PC, sin límite de tamaño.
   - Un solo servidor puede listar las sesiones y dejarte elegir a cuál escribir.
   - Las notificaciones llegan por Web Push.
   - Hay proyectos de los que se puede sacar código: ClaudeBud (PWA con Web Push y Tailscale, licencia MIT), Better Claude RC y Claude Remote.
2. **Alternativa: Matrix con Element X y un plugin de canal que ya existe** (zekker6, Dave700r o bakhtarian).
   - El canal ya está escrito, pero montar el servidor y el push en Windows es más trabajo y no está verificado.
3. **SimpleX** es la más privada, pero el bot no tiene soporte claro en Windows, las notificaciones en iPhone son débiles y los archivos caducan a los 2 días.

Fuentes de esta ronda:
- ntfy, configuración: https://docs.ntfy.sh/config/
- SimpleX, preguntas frecuentes: https://simplex.chat/faq/
- SimpleX, librería en npm: https://www.npmjs.com/package/simplex-chat
- Tuwunel (servidor de Matrix): https://github.com/matrix-construct/tuwunel
- Canales de Matrix: https://claudepluginhub.com/plugins/dave700r-matrix , https://www.claudepluginhub.com/marketplaces/bakhtarian-matrix-channel
- ClaudeBud: https://pypi.org/project/claudebud/0.1.4/
- Better Claude RC: https://pypi.org/project/better-claude-rc/
- Claude Remote: https://github.com/mrtig-afk/claude-remote/releases
