# livi-kuksa

Connects LIVI to an Eclipse KUKSA Databroker over `kuksa.val.v2`.

Copyright (C) 2026 Lasse Heitgres, licensed under the GNU General Public License v3.0 or later.

## What LIVI does on the broker

LIVI reads the car. It subscribes to every VSS signal it knows and uses the same paths as the broker. Only units are converted, when the broker uses a different one.

LIVI is the provider for its own signals. These are the ones it reports, such as `HMI.Brightness`, `Media.Played` or `SmartphoneProjection`, and the position when LIVI's own GPS is on. LIVI publishes them whenever they change. Other clients can set LIVI's actuators, such as `HMI.Key` or `HMI.CurrentPage`, with `Actuate`.

LIVI also sets the car. When the phone or an API client changes one of the car's actuators, for example the climate, LIVI passes it on with `Actuate`. It only does this when the value differs from what the car reports, so an echo never goes back to the car. If the car refuses, LIVI goes back to the car's value.

Each signal has one provider. If another provider already holds one of LIVI's signals, LIVI leaves it alone and says so in the log.

## Token

Without authorization on the broker, LIVI needs no token. With it, put the token in `kuksa/token` and give its `scope` claim:

- `read` for the car's signals
- `provide` for LIVI's own signals
- `actuate` for the car's actuators LIVI should set

Each can be limited to a branch, for example `actuate:Vehicle.Cabin.HVAC`. If the token is missing a scope, LIVI keeps doing what it is allowed to do.

## Clients

LIVI serves VISS itself, see [API.md](../../../API.md). With a broker in the car, apps can just as well talk to the broker, over `kuksa.val.v2` or over VISS when the broker runs with `--enable-viss`. They see the same signals there, because LIVI provides its own on the broker.

## Origin

`proto/kuksa/val/v2` is taken unchanged from [eclipse-kuksa/kuksa-proto](https://github.com/eclipse-kuksa/kuksa-proto) at commit 28bf76ae57085dad425eedd95bc7bd442e1314a7, the revision KUKSA Databroker 0.7.2 builds with. Those files are Copyright Contributors to the Eclipse Foundation, licensed under the Apache License 2.0.
