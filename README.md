# GNUSync (v0.1.7)

Cliente de escritorio para Linux que ofrece **sincronización de Google Drive en tiempo real al estilo iCloud**, empaquetado como `.AppImage` autocontenido. Construido con **Rust + Tauri v2**, **React + TypeScript + Tailwind CSS** y sidecar oficial de **rclone**.

📦 **Descargar `.AppImage` para Linux:** [Último Release (v0.1.7)](https://github.com/avaloslucas/gnusync/releases/latest)

## Novedades de la última versión (v0.1.7)

- **Menú persistente del *system tray* (`tray.rs`):** actualización *in-place* sin reconstruir el menú en cada evento, sanitización segura de texto (`&` y caracteres UTF-8 multibyte) y vista rápida de los últimos 3 archivos sincronizados con ícono de acción.
- **Auto-actualizador más confiable:** validación insensible a mayúsculas/minúsculas para URLs de GitHub Releases (`GNUSync`/`gnusync`) y soporte para el host oficial `github-releases.githubusercontent.com` en redirecciones HTTPS.
- **Notas de versión enriquecidas en el modal de actualización (`UpdateModal`):** renderizado formateado de títulos, listas, negritas y código inline, además de mejor ajuste de líneas largas en mensajes de error.

## Características principales

- Sincronización continua y transparente de Google Drive en Linux.
- Interfaz moderna en escritorio con ícono en bandeja del sistema (*system tray*) y notificaciones nativas.
- Asistente de configuración inicial (*onboarding*) con soporte para credenciales OAuth propias de Google Cloud Console (tus claves y tokens se almacenan localmente en tu equipo, nunca en servidores externos).
- Empaquetado en un `.AppImage` autocontenido con runtime `libfuse3` y `rclone` integrado.

## Instalación rápida (Linux `.AppImage`)

1. Descargá `GNUSync_0.1.7_amd64.AppImage` desde la sección [Releases](https://github.com/avaloslucas/gnusync/releases).
2. Dale permisos de ejecución y ejecutalo:
   ```bash
   chmod +x GNUSync_0.1.7_amd64.AppImage
   ./GNUSync_0.1.7_amd64.AppImage
   ```
   *(Podés integrarlo al menú de aplicaciones de Linux usando [appimage-setup](https://github.com/avaloslucas/appimage-setup)).*

## Compilación desde el código fuente

```bash
# 1. Instalar dependencias JS/TS
npm install

# 2. Descargar y verificar por SHA256 el sidecar oficial de rclone
npm run fetch-rclone

# 3. Ejecutar en modo desarrollo
npm run tauri dev

# 4. Construir el .AppImage final en dist-appimage/
npm run build:appimage
```

## Privacidad y seguridad

GNUSync funciona 100% de forma local entre tu computadora y tu cuenta de Google Drive. No incluye credenciales preconfiguradas ni recopila telemetría.

## Apoyar el proyecto

Si este proyecto te resultó útil y querés colaborar con su desarrollo continuo, podés hacer una contribución voluntaria:

[![Contribuir con PayPal](https://img.shields.io/badge/Contribuir-PayPal-00457C?style=for-the-badge&logo=paypal&logoColor=white)](https://paypal.me/lavalos84)

## Licencia

© 2026 Dr. Lucas Serafín Ávalos. **Todos los derechos reservados.** Ver el archivo [LICENSE](LICENSE) para más detalles.
