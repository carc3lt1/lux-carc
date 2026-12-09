# Ejemplos Lux v4.0.0 — Ecosistema Políglota y Contenedores OCI

## 1. Orquestador políglota (`pide puente` + `NucleoLux`)
```bash
lux auditar ejemplos/v40_poliglota/orquestador.lux
lux ejecutar ejemplos/v40_poliglota/orquestador.lux
```

## 2. Cliente Docker Engine API y empaquetado OCI (`pide docker`)
```bash
lux auditar ejemplos/v40_poliglota/docker_oci.lux
lux empaquetar --docker ejemplos/v40_poliglota/docker_oci.lux --salida dist-docker-demo --puerto 8080
```

## 3. Sidecar inverso `lux puente` y SDKs de cero dependencias
```bash
lux puente --sdk todos --salida ./lux_sdk
python3 ./lux_sdk/lux.py
php ./lux_sdk/Lux.php
bash ./lux_sdk/lux.sh
java ./lux_sdk/Lux.java
```
