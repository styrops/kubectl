# kubectl

Looks at a Kubernetes cluster from a cell of [cellsh](https://github.com/styrops/cellsh), with the
commands of the usual `kubectl`. It is **read-only**: a command that could change the cluster is an
error, and nothing is sent.

```console
work:/ $ kubectl get pods
NAME    READY   STATUS             RESTARTS   AGE
web-1   0/1     CrashLoopBackOff   20         5d

work:/ $ kubectl delete pod web-1
error: `kubectl delete` can change the cluster, and kubectl is read-only here. Nothing was sent
```

It is a new program and not the original one, so it does not have everything.

## What keeps the cluster safe

1. **The program** has one function that sends, and that can only send `GET`.
2. **The rules** that come with it allow the addresses that it needs. They leave out secrets, and also
   `exec`, `attach`, `port-forward` and `proxy`, which can change something although they can be
   asked for with `GET`.
3. **A promise** that you write, see below, is about all programs in the cell. cellsh refuses each
   rule that could break it.

**The login is never in the cell.** cellsh keeps it outside and adds it to a request on its way out.
kubectl refuses `--token` and the like, and a kubeconfig that has a login in it.

## Start

You need a cell, here called `work`. All of this is done outside of it.

1. Give the login to cellsh. If your kubeconfig has a certificate, this takes it from there, in
   `bash`. It only reads the file, and does not ask the cluster anything:

       part() { kubectl config view --raw --minify --flatten -o jsonpath="{$1}"; }
       cellsh login add cluster "$(part .clusters[0].cluster.server)" \
         --certificate <(part .users[0].user.client-certificate-data | base64 -d) \
         --key <(part .users[0].user.client-key-data | base64 -d) \
         --authority <(part .clusters[0].cluster.certificate-authority-data | base64 -d)

   With a token instead, use `--token` in place of `--certificate` and `--key`. A login that may only
   read, such as one with the role `view`, is best: then the cluster itself refuses changes too.

2. Write this in `common.rules` in the folder `rules` of the cell, with the address of your cluster:

       site cluster https://10.0.0.1:6443
         local
         login cluster

       never POST or PUT or PATCH or DELETE cluster /*

   and let it count with `cellsh rules apply work`. Leave out `local` if the address is public.

3. Install kubectl. `make package` builds it, which expects the `cellsh` repository beside this one,
   and prints the line to use. cellsh shows its rules and asks.

4. Say in the cell where the cluster is, in `~/.kube/config`. It is a usual kubeconfig without `users`:

       clusters:
       - name: main
         cluster:
           server: https://10.0.0.1:6443
       contexts:
       - name: main
         context:
           cluster: main
           namespace: default
       current-context: main

`cellsh log work` shows all that was sent, and what was stopped.

## What it can do

| Command | With |
|---|---|
| `get` | types, short names, `TYPE/NAME`, `all` and kinds that were added to the cluster. `-A`, `-l`, `-L`, `-w`, `--field-selector`, `--sort-by`, `--show-labels`, `--ignore-not-found`, and `-o` with `wide`, `json`, `yaml`, `name`, `jsonpath=` or `custom-columns=` |
| `describe` | all fields of an object, and its events |
| `logs` | a pod, `TYPE/NAME` or `-l`. `-c`, `-f`, `-p`, `--tail`, `--since`, `--all-containers`, `--prefix`, `--timestamps` |
| `events` | `--for TYPE/NAME`, `--types` |
| `top` | `nodes` and `pods`, if the cluster has metrics |
| `rollout` | `status` and `history` |
| others | `api-resources`, `api-versions`, `cluster-info`, `version`, `config view` |

Differences from the original:

- `describe` has one form for all kinds, the one that kubectl uses for kinds it does not know.
- `rollout status` does not wait. Its exit code is 1 until the rollout is done.
- `logs -f` follows one container at a time, and ends after 10 minutes of silence or 64 MiB.
- `auth can-i`, `diff`, `explain`, `wait` and `-o go-template` are not built.
- Kinds that were added to the cluster need Kubernetes 1.27 or later.

Config maps and logs can have passwords in them. If yours do, take `"configmaps"` out of the rules, or
leave out the rule for `log`. An agent in the cell can read all that kubectl can.

## Tests

`make test` runs kubectl in a real cell against a made-up cluster on the same machine. The tests do not
use your settings, and cannot reach a real cluster.

MIT license.
