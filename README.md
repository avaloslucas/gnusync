# GNUSync (v0.1.5)

Cliente de escritorio para Linux que ofrece **sincronización de Google Drive en tiempo real al estilo iCloud**, empaquetado como `.AppImage` autocontenido. Construido con **Rust + Tauri v2**, **React + TypeScript + Tailwind CSS** y sidecar oficial de **rclone**.

📦 **Descargar `.AppImage` para Linux:** [Último Release (v0.1.5)](https://github.com/avaloslucas/gnusync/releases/latest)

## Novedades de la última versión (v0.1.5)

- **Auto-actualizador integrado desde GitHub Releases:** búsqueda automática y manual de nuevas versiones con modal interactivo (`UpdateModal`), descarga en streaming con barra de progreso, política estricta de redirecciones HTTPS a dominios oficiales de GitHub, verificación criptográfica **SHA-256** (*fail-closed* con `.AppImage.sha256`), reinstalación automática con `appimage-setup` (o reemplazo atómico portable) y reinicio limpio.
- **Eficiencia en segundo plano y arranque más rápido:** bucle reactivo sin despertares periódicos innecesarios en reposo, suspensión de actualizaciones a WebKitGTK/React cuando la ventana está oculta en el tray (sincronizando un único snapshot fresco al volver a mostrarla), cliente HTTP/TLS compartido, salida rápida de segundas instancias (<20 ms) y mejor tolerancia de *autostart* con `StatusNotifierWatcher` en GNOME/Plasma.
- **Seguridad y robustez del motor:** protección anti-TOCTOU con reserva atómica al aprobar borrados masivos, consultas SQLite en `spawn_blocking`, limpieza y compactación automática de papelera/actividad/WAL, y mejoras en la integración con Google Drive API y el *poller* de cambios.
- **Mejoras de interfaz y escalado:** ajustes de diseño y usabilidad en `Sidebar`, `SettingsView`, `FoldersView`, modales de carpetas y `useUiScale`.

## Características principales

- Sincronización continua y transparente de Google Drive en Linux.
- Interfaz moderna en escritorio con ícono en bandeja del sistema (*system tray*) y notificaciones nativas.
- Asistente de configuración inicial (*onboarding*) con soporte para credenciales OAuth propias de Google Cloud Console (tus claves y tokens se almacenan localmente en tu equipo, nunca en servidores externos).
- Empaquetado en un `.AppImage` autocontenido con runtime `libfuse3` y `rclone` integrado.

## Instalación rápida (Linux `.AppImage`)

1. Descargá `GNUSync_0.1.5_amd64.AppImage` desde la sección [Releases](https://github.com/avaloslucas/gnusync/releases).
2. Dale permisos de ejecución y ejecutalo:
   ```bash
   chmod +x GNUSync_0.1.5_amd64.AppImage
   ./GNUSync_0.1.5_amd64.AppImage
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
