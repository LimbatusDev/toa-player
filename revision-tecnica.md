# Revisión técnica de Toa Player

Base de la revisión: `f5493bd`. Los hallazgos y tiempos de este documento
describen esa versión. La lista de seguimiento recoge el avance posterior.
Se revisaron 178 archivos Rust y Slint (33.626 líneas, incluidas las pruebas).

## Seguimiento

| Estado | Prioridad | Trabajo | Esfuerzo estimado |
| --- | --- | --- | --- |
| [x] | Alta | 1. Evitar acciones sobre otro episodio tras reordenar el feed | Bajo |
| [x] | Alta | 2. Conservar la privacidad de los episodios al escanear y restaurar | Medio |
| [x] | Alta | 3. Sacar las operaciones de almacenamiento de podcasts del hilo de Slint | Alto |
| [x] | Media | 3. Reutilizar los episodios al volver a seleccionar el mismo podcast | Bajo |
| [x] | Media | 4. Separar los menús de podcasts y compartir la lógica de selección | Bajo |
| [x] | Baja | 4. Separar filas, suscripción y diálogos de podcasts | Bajo |
| [x] | Media | 5. Evitar la doble decodificación de portadas descargadas | Bajo |
| [x] | Media | 6. Reutilizar las agrupaciones del catálogo | Medio-alto |
| [x] | Baja | 7. Centralizar las frecuencias y los límites del ecualizador | Bajo |
| [x] | Media | 8. Reutilizar las entradas y las filas de Slint al renombrar | Bajo |
| [x] | Media | 8. Evitar que renombrar una lista reescriba todas sus entradas | Medio-alto |
| [x] | Baja | 9. Incluir macOS en las comprobaciones de CI | Bajo |
| [x] | Baja | 9. Comparar las seis mediciones en desarrollo y `release` | Bajo |
| [x] | Baja | 9. Actualizar las tareas de escritorio | Bajo |

## Arquitectura que conviene conservar

- [toa-core](crates/toa-core/src/) separa dominio, aplicación y puertos sin
  dependencias externas. [main.rs](src/main.rs) conecta los adaptadores.
- Slint y las teclas multimedia utilizan los mismos comandos. El
  [hilo de reproducción](src/adapters/inbound/desktop/worker.rs) es dueño del
  reproductor y serializa las operaciones. Los escaneos y los
  [observadores](crates/toa-core/src/application/player/observers.rs)
  trabajan por separado.
- `Arc` permite compartir la biblioteca y la cola. El guardado de sesión
  aprovecha las escrituras incrementales. Las portadas se cargan en segundo
  plano con una caché de hasta 96 entradas por modelo.
- Mantener estos límites al refactorizar. Las mediciones actuales permiten
  abordar problemas concretos sin introducir más crates ni otro entorno
  de ejecución asíncrono.

## Fallos reproducidos

### 1. El menú puede borrar la descarga de otro episodio

El [menú contextual](ui/views/podcasts.slint) conserva la posición de la
fila (ahora en [podcast-menus.slint](ui/views/podcast-menus.slint)).
[Al actualizar](src/adapters/inbound/desktop/podcasts/refresh.rs),
el panel de detalles recupera el episodio por GUID, pero el menú conserva
el índice anterior. [El borrado](src/adapters/inbound/desktop/podcasts/downloads.rs)
resuelve ese índice en el modelo actualizado y elimina el archivo.

En la prueba, la fila 1 de `[episodio 2, episodio 1]` pasó a representar
el episodio 2 al insertar el 3 al principio. La acción con el índice anterior
borró el archivo del 2 y dejó el del 1. Se usaron descargas temporales.

**Criterio de aceptación:** al cambiar el orden, el filtro o la suscripción,
cerrar el menú o conservar su objetivo por `(feed_url, guid)`. Proteger
también reproducción, cola, descarga, cancelación y estado de escucha.

**Corrección:** al sustituir el modelo se cierra el menú y se invalida la
fila seleccionada para todas sus acciones. La [prueba de regresión](src/adapters/inbound/desktop/tests/podcasts.rs)
comprueba que las dos descargas siguen en disco después de la actualización.

### 2. Privacidad de los episodios al actualizar la biblioteca

La [política de privacidad](PRIVACY.es.md) excluye de las integraciones los
episodios iniciados desde Podcasts. El mismo archivo abierto por separado
puede tratarse como música. La [carpeta de descarga predeterminada](src/preferences.rs)
puede estar dentro de una biblioteca vigilada.

La [reproducción de podcasts](src/adapters/inbound/desktop/podcasts/playback.rs)
usa `title_tagged: false`. Al descubrir una descarga etiquetada, el
[escaneo](crates/toa-core/src/application/player/mod.rs) actualiza la
[cola por ID](crates/toa-core/src/application/playback/mod.rs).
La [restauración de sesión](src/adapters/outbound/storage/session.rs)
también recupera la pista de la biblioteca por ID.

Con el archivo Opus de prueba, el [publicador](src/adapters/outbound/integrations/mod.rs)
descartó los metadatos al comenzar, pero los aceptó después del escaneo y al
reanudar tras reiniciar. Se inspeccionaron mensajes internos sin enviar
datos a servicios externos.

**Criterio de aceptación:** conservar la procedencia por entrada de la cola,
incluso al reordenar, actualizar metadatos o restaurar una sesión. Probar el
mismo archivo abierto desde Podcasts y desde la biblioteca, y mantener la
compatibilidad con bases de datos anteriores.

**Migración:** el esquema 8 de `music.sqlite3` guarda la procedencia por
entrada. Las colas anteriores carecen de ese dato y conservan el tratamiento
previo como música. Para que una descarga ya encolada quede identificada como
episodio, hay que volver a añadirla desde Podcasts.
La [prueba de privacidad](src/adapters/inbound/desktop/tests/podcasts.rs)
abre la misma descarga como episodio y como música, escanea la biblioteca,
intercambia las dos entradas de la cola y comprueba la procedencia de cada
una al restaurar la sesión.

## Estructura, duplicación y rendimiento

### 3. Persistencia de podcasts en el hilo gráfico

[Podcasts](src/adapters/inbound/desktop/podcasts.rs) mantiene directamente
`PodcastStore`, la selección, los modelos, suscripciones, descargas y progreso.
La red ya se ejecuta en segundo plano. Al recibir el resultado, Slint espera
la escritura, la relectura de episodios y la comprobación de archivos.
[SQLite](src/adapters/outbound/podcasts/store.rs) recupera y descifra también
descripciones completas. El acceso inicial al llavero puede añadir demora.

Trasladar consultas, escrituras y comprobaciones de archivos a un hilo de
trabajo dedicado. Separar callbacks y conversión a modelos de la lógica de
aplicación. Descartar respuestas obsoletas al cambiar de selección. Evaluar
carga diferida de descripciones, reutilización de episodios y actualizaciones
por fila. Conservar la búsqueda local en las notas y la detección de discos
que vuelven a estar disponibles.

**Avance:** al pulsar de nuevo sobre la suscripción activa se conservan los
episodios y el índice de búsqueda. Se comprueba la disponibilidad de los
archivos sin volver a leer y descifrar el feed. Con `podcast_timings`, la
mediana pasó de 387,63 ms a 1,04 ms para 1.000 episodios sin descargas. El
procesamiento inicial seguía tardando 771,88 ms. Cambiar a otro podcast
todavía requiere consultar SQLite.

**Implementación:** el [hilo de almacenamiento](src/adapters/inbound/desktop/podcasts/storage.rs)
abre SQLite y el llavero, procesa lecturas y escrituras en orden y comprueba
los archivos. Al cerrar, termina las escrituras recibidas. Slint conserva la
lista visible hasta que llega la selección solicitada y descarta respuestas
anteriores. Los cambios de progreso actualizan la fila correspondiente. Se
mantienen las notas para buscar sin conexión; leerlas bajo demanda retrasaría
la primera búsqueda. La verificación final antes de reproducir o encolar se
hace en el hilo de reproducción.

En `podcast_timings` con 1.000 episodios, enviar la suscripción al hilo tardó
3,58 µs y publicar los episodios en Slint 0,93 ms. El total hasta ver la
lista fue 777,23 ms en perfil `test`. La espera de SQLite queda fuera del
hilo gráfico; estas mediciones excluyen la descarga de red.

### 4. Vista de podcasts y duplicación

El análisis encontró poca duplicación literal extensa en Rust. En Slint,
[podcasts.slint](ui/views/podcasts.slint) tenía 1.158 líneas y repetía
`has-podcast`, `current-podcast` y sus valores por defecto en la vista y
los diálogos. Centralizar la selección en [PodcastState](ui/music.slint)
y extraer componentes por responsabilidad: filas, menús, suscripción y
detalles. Conservar los textos traducibles y la navegación por teclado.

**Implementación:** la vista coordina las [filas](ui/views/podcast-rows.slint)
y los menús. Los [diálogos](ui/views/podcast-dialogs.slint) componen el
[formulario de suscripción](ui/views/podcast-subscription.slint) y los
[detalles del episodio](ui/views/episode-details.slint). `PodcastState`
expone la selección para todos los componentes.

### 5. Portadas de podcasts

En una descarga sin caché, [download_cover](src/adapters/outbound/podcasts/download.rs)
decodifica la imagen para validarla antes de escribirla.
[cached_pixels](src/adapters/inbound/desktop/artwork.rs) abre el archivo y
lo decodifica otra vez. Reutilizar la imagen validada cuando se necesitan
píxeles de inmediato. Mantener la escritura atómica, los límites de tamaño,
la lectura de caché y la alternativa de usar la portada completa si falta
una miniatura.

**Implementación:** la descarga devuelve la imagen decodificada al validar
una portada nueva. La interfaz aprovecha esos píxeles. Si la portada ya
estaba en caché, la lee del disco en el hilo de carga de imágenes.

### 6. Reconstrucción del catálogo

[Controller::render](src/adapters/inbound/desktop/rendering.rs) puede llamar
a [Catalog::rebuild](src/adapters/inbound/desktop/catalog.rs) desde Slint.
La indexación textual ya se hace en segundo plano. La
[agrupación](src/adapters/inbound/desktop/catalog/index.rs), la generación
de álbumes y modelos y la actualización de filtros siguen siendo síncronas.
Algunos cambios de cola y listas reconstruyen agrupaciones sin cambios en
las pistas de la biblioteca.

Separar las agrupaciones de la biblioteca de los elementos adicionales.
Reutilizar las primeras mientras se conserve la misma biblioteca. Medir
el coste restante y evaluar preparar los grupos fuera del hilo gráfico.
Conservar la selección y descartar resultados de versiones anteriores.

**Implementación:** mientras se conserva la misma versión de las pistas,
se sustituyen únicamente los grupos externos a la biblioteca. Se conservan
las filas, filtros, portadas y selecciones válidas de la biblioteca. El
índice de búsqueda sigue rechazando resultados de escaneos anteriores.
En `browse_timings`, actualizar el catálogo por una pista externa con un
filtro activo pasó de 134,99 ms a 7,13 µs de mediana en perfil `test`.
La primera agrupación sigue siendo síncrona: la cola y las listas necesitan
las posiciones de la misma versión antes de publicar sus filas. Moverla
requeriría coordinar esas tres vistas al recibir cada escaneo.

### 7. Ecualizador

Las frecuencias, límites de ganancia y preajustes se reparten entre
[audio](src/adapters/outbound/audio/equalizer.rs),
[ajustes](src/adapters/inbound/desktop/settings.rs),
[gráfica](ui/components/equalizer-graph.slint) y
[vista](ui/views/settings-equalizer.slint). Mantener una fuente de valores
numéricos en Rust y exponerlos a Slint. Conservar las etiquetas traducibles
en la interfaz y la validación de valores en el procesamiento de audio.

**Implementación:** el [dominio](crates/toa-core/src/domain/playback.rs)
define las frecuencias y el límite de ganancia. Los ajustes de Rust vinculan
cada preajuste a sus ganancias y envían al gráfico las frecuencias, el
límite y el orden de los preajustes. Slint conserva las traducciones.

### 8. Ediciones de listas largas

[Library::edit_playlist](crates/toa-core/src/application/library/playlists.rs)
clona todas las entradas incluso al renombrar. En
[SQLite](src/adapters/outbound/storage/playlists.rs), cada fila contiene
el nombre de la lista, por lo que hay que actualizar todas sus entradas.
Las ediciones ya se ejecutan fuera del hilo gráfico.

Evaluar un identificador estable (`playlists.id`, `playlist_entries.playlist_id`)
en la próxima migración. Verificar listas vacías, repetidos, orden, conflictos
entre instancias y actualización de bases existentes. Conservar el guardado
incremental de la cola.

**Avance:** un cambio de nombre conserva el `Arc` de las entradas. Slint
reutiliza las filas visibles y actualiza el nombre y la posición de la lista
tras confirmar el cambio. Las ediciones de contenido siguen sustituyendo el
`Arc`, para descartar acciones pendientes sobre filas obsoletas.

**Migración:** la [versión 9](src/adapters/outbound/storage/migrations.rs)
de `music.sqlite3` asigna un identificador a cada lista y copia sus entradas
en una transacción. Conserva el orden, repeticiones, listas vacías y claves
locales y remotas. Al renombrar se modifica una fila de `playlists`. En la
prueba con 10.001 canciones pasamos de actualizar 10.001 entradas a cero.
Con 100.000 canciones la mediana de `playlist_timings` bajó de 213,57 ms a
0,28 ms en perfil `test`. Ante escrituras de otra instancia se comprueba
el contenido antes de renombrar. Una versión anterior de Toa no podrá abrir
el esquema 9; para volver atrás hace falta una copia previa de la base.

### 9. Verificación y mantenimiento

- Valorar macOS en [CI](.github/workflows/ci.yml) junto a Windows, Ubuntu y
  Fedora, especialmente por las integraciones específicas de plataforma.
  La matriz nativa incluye `macos-15`, la misma imagen del flujo de
  empaquetado, y ejecuta Clippy, pruebas y compilación.
- En [improvements.md](improvements.md) quedaron marcadas la carga de portadas
  en segundo plano, las funciones de bandeja, los controles del minirreproductor,
  la restauración de la ventana y la pausa de animaciones ya implementadas.
  Las mediciones y funciones de escritorio pendientes tienen entradas propias.
- Incorporar regresiones para los dos fallos y mediciones repetibles para
  podcasts y listas. Comparar perfiles de desarrollo y `release` en el mismo
  equipo antes de fijar objetivos.

`playlist_timings` mide siete ediciones de cada tipo y comprueba la lista al
reabrir SQLite. `browse_timings` mide también siete cambios de cola con un
filtro activo y las mismas 100.000 pistas en la biblioteca.
Antes de optimizar, las medianas con 100.000 entradas en perfil `test`
fueron 134,99 ms por cambio de cola y 213,57 ms por cambio de nombre.

## Comparación después de las mejoras

Apple M4 Pro (arm64), macOS 27.3, Rust 1.101.0. Se ejecutaron las seis
pruebas manuales en serie en el mismo equipo, con datos sintéticos. El
perfil `test` hereda la configuración de desarrollo sin optimizaciones.
Cada columna corresponde a una ejecución del conjunto. Las filas que
indican mediana agrupan varias muestras dentro de esa ejecución.

| Operación | `test` | `release` |
| --- | ---: | ---: |
| Catálogo inicial con filtro pendiente, 100.000 pistas | 115,59 ms | 22,74 ms |
| Agrupar 100.000 pistas | 68,35 ms | 11,60 ms |
| Crear el índice de búsqueda | 223,56 ms | 14,86 ms |
| Buscar en el índice | 5,54 ms | 0,80 ms |
| Ordenar por título | 41,21 ms | 4,52 ms |
| Actualizar el catálogo por una pista externa, filtro activo (mediana) | 6,08 µs | 2,08 µs |
| Cambiar a Canciones y renderizar 2.000 pistas por software (mediana) | 64,43 ms | 3,63 ms |
| Procesar una suscripción de 1.000 episodios, sin red | 770,02 ms | 62,93 ms |
| Publicar los episodios en Slint, incluido en el tiempo anterior | 0,81 ms | 0,13 ms |
| Volver a seleccionar esa suscripción (mediana) | 1,00 ms | 0,15 ms |
| Guardar la cola tras añadir una pista a 100.000 (mediana) | 0,30 ms | 0,25 ms |
| Añadir una entrada a una lista de 100.000 y guardar (mediana) | 6,27 ms | 2,38 ms |
| Renombrar una lista de 100.000 y guardar (mediana) | 0,28 ms | 0,24 ms |

La primera carga del catálogo sigue siendo la operación síncrona más
costosa de esta comparación en `release`. El cambio de cola mide solo
`Catalog::rebuild`. La prueba de renderizado toma una captura de 1280 × 820
en el backend de pruebas de Slint. Siguen pendientes las mediciones con
GPU y bibliotecas reales, antes de fijar objetivos de rendimiento.

Para repetir ambas ejecuciones desde la raíz:

```sh
cargo test -p toa --bin toa --locked -- timings --ignored --nocapture --test-threads=1
cargo test --release -p toa --bin toa --locked -- timings --ignored --nocapture --test-threads=1
```

## Mediciones de referencia antes de las mejoras

Perfil `test` sin optimizaciones, datos sintéticos. Son operaciones distintas,
algunas solapadas; los tiempos no se suman. El renderizado por software
de prueba tardó aproximadamente 61–71 ms para grupos de 100 a 2.000 canciones.

| Operación con 100.000 pistas | Tiempo |
| --- | ---: |
| Reconstruir el catálogo con un filtro pendiente | 124,815 ms |
| Agrupar | 71,162 ms |
| Crear el índice de búsqueda | 223,405 ms |
| Buscar en el índice | 5,585 ms |
| Ordenar por título | 41,376 ms |
| Abrir la carpeta principal | 24,240 ms |
| Filtrar canciones (mediana) | 14,390 ms |
| Filtrar álbumes (mediana) | 6,791 ms |
| Filtrar artistas (mediana) | 8,310 ms |
| Filtrar géneros (mediana) | 8,022 ms |
| Filtrar carpetas (mediana) | 0,217 ms |
| Guardar la cola tras añadir una canción | 0,251 ms |

En una prueba temporal con 1.000 episodios, descripciones de 1 KiB y SQLite
en memoria, procesar el resultado de una suscripción tardó **792,29 ms** y
volver a seleccionar el podcast **382,39 ms**. Una ejecución, sin descarga
de red ni acceso al llavero del usuario. La prueba manual `podcast_timings`
repite el escenario y usa la mediana de siete selecciones.

Ediciones medidas en otra prueba temporal, medianas de siete ejecuciones:

| Operación | 1.000 canciones | 100.000 canciones |
| --- | ---: | ---: |
| Añadir a la cola con una instantánea visible, sin guardar | 0,013 ms | 2,50 ms |
| Añadir a una lista y guardar | 0,40 ms | 5,80 ms |
| Renombrar una lista y guardar | 2,25 ms | 269,55 ms |

En la revisión inicial pasaron formato, Clippy, las pruebas seleccionadas de
reproducción, podcasts, búsqueda e integraciones y las cuatro mediciones
manuales existentes. La suite completa quedó fuera de esa revisión.
