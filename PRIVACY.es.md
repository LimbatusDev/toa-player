# Privacidad en Toa

Puedes escuchar música local sin crear una cuenta. Toa no incluye analítica, publicidad ni informes automáticos de errores. Lee los archivos en tu equipo. No envía el audio, las rutas de tus archivos ni las portadas locales a los servicios musicales.

## Modo sin conexión

Ajustes → General → Modo sin conexión pausa las solicitudes de internet de Toa, los enlaces web y la actividad de Discord. Puedes buscar en tu biblioteca, leer letras locales y reproducir episodios descargados. El ajuste se mantiene al reiniciar. Una solicitud ya enviada puede terminar. Las descargas se cancelan en la siguiente comprobación de la transferencia.

Toa no guarda las escuchas sin conexión para enviarlas después. Si vuelves a conectarte durante una reproducción privada, el envío se reanuda con la siguiente pista. Se pueden reintentar envíos pendientes anteriores. Los controles locales, el llavero y las carpetas montadas son independientes. Una unidad de red u otra aplicación puede seguir usando la red.

## Historial de escucha local

Por defecto, Toa guarda cada reproducción en `music.sqlite3`, con la ruta o el identificador de la pista, el título, el artista, la hora de inicio y el tiempo de escucha. Toa calcula las estadísticas y los resúmenes anuales a partir de este historial en tu equipo, incluso sin conexión. Nunca envía el historial ni las estadísticas a servicios externos.

En **Escuchar → Historial de escucha** puedes desactivar el registro o borrar el historial, las estadísticas y los discos recientes. Al desactivarlo se conservan las reproducciones anteriores. Si vuelves a activarlo, el registro se reanuda con la siguiente reproducción. Estos controles mantienen la cola, el progreso de los episodios y los ajustes para compartir actividad.

## Compartir actividad

Last.fm, ListenBrainz y Discord están desconectados al principio. Puedes conectarlos por separado durante la bienvenida o en Ajustes → Integraciones. Solo se comparten canciones con etiquetas de título y artista. Se excluyen los episodios reproducidos desde Podcasts. Un archivo etiquetado que abras por separado se tratará como música.

- Last.fm recibe la canción actual, el artista, el álbum y la duración si están disponibles, y la hora de las escuchas registradas. La visibilidad depende de tu perfil. La autorización abre Last.fm en el navegador. https://www.last.fm/legal/privacy
- ListenBrainz recibe datos similares y la versión de Toa. Tu historial puede aparecer en descargas públicas de datos bajo CC0. https://listenbrainz.org/login/
- Discord recibe título, artista, álbum, progreso y pausas a través de su aplicación de escritorio. Otras personas pueden ver tu actividad según tus ajustes de Discord. https://discord.com/privacy

Las credenciales se guardan en el llavero del sistema. Toa guarda los nombres de cuenta, el identificador de la aplicación de Discord y las escuchas pendientes en integrations.sqlite3. Los envíos fallidos pueden reintentarse al reiniciar. Desconectar detiene el envío y borra las escuchas pendientes de esa cuenta. Desbloquea el llavero si se solicita para terminar de borrar las credenciales. Para borrar datos ya enviados o revocar el acceso, usa las opciones de tu cuenta en el servicio.

## Letras y podcasts

Cuando buscas letras en línea, LRCLIB recibe el título y el artista, además del álbum y la duración si están disponibles. Toa puede guardar la letra sincronizada junto a tu canción en un archivo .lrc. https://lrclib.net/

Los podcasts están habilitados por defecto. Al buscar en iTunes, Apple recibe tu consulta. El filtro de episodios de una suscripción es local. Ver resultados o episodios puede descargar portadas. Al suscribirte, Toa contacta con el proveedor y, por defecto, busca novedades cada hora mientras está abierto. En Ajustes → Podcasts puedes elegir la actualización manual o desactivar los podcasts. Al descargar audio se contacta con el servidor del episodio. Puede haber redirecciones y servidores de terceros. Los servidores pueden ver tu IP y la versión de Toa. https://www.apple.com/legal/privacy/

Usa solo enlaces HTTPS de confianza. Un enlace privado puede dar acceso a contenido de pago. Toa cifra las URL de suscripciones, audio y portadas, los identificadores de episodios, las descripciones y los validadores HTTP con una clave del llavero del sistema. Las suscripciones anteriores se migran cuando el llavero está disponible. Si pierdes la clave, perderás el acceso a esos registros. Las copias antiguas pueden contener enlaces sin cifrar. Protege los enlaces, las copias y los registros. Cancelar la suscripción conserva los archivos descargados y las portadas en caché.

## Datos locales y controles de Linux

**Ajustes → Fuentes → Crear copia de seguridad** guarda un archivo sin cifrar con el catálogo, las rutas, las listas, los favoritos, los artistas seguidos y el historial de reproducción, incluidos los podcasts reproducidos. Se excluyen el audio, las suscripciones y las credenciales de tus cuentas. Protege las copias y restaura solo archivos de confianza.

La biblioteca, las rutas, las listas, el historial, los ajustes, el progreso de los episodios y las cachés se guardan en tu equipo. Toa no cifra estos datos ni el audio descargado. En Linux se usan las carpetas de datos y configuración de XDG (normalmente ~/.local/share/toa y ~/.config/toa). Las descargas van por defecto a Podcasts en tu carpeta de música o personal. Para restablecer Toa, desconecta tus cuentas, cierra la aplicación y elimina las carpetas del perfil. Borra las descargas y las letras por separado.

Los controles de escritorio de Linux (MPRIS) están activos por defecto. Las aplicaciones de tu sesión pueden leer títulos, artistas, álbumes, posición, duración y la ruta local de la portada, y controlar la reproducción. Para dejar de publicar estos datos, desactiva Controles del escritorio (MPRIS) en Ajustes → Atajos. Desactivar solo las teclas multimedia hace que Toa ignore los comandos de reproducción.

Los enlaces al proyecto, las versiones y las cuentas se abren en el navegador predeterminado. Cada servicio externo aplica su propia política de privacidad.
